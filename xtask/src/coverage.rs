use crate::{Result, building::cargo_artifacts, cargo, json_file, output, root, testing};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    env,
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const SOURCE_DIRECTORIES: &[&str] = &[
    ".cargo",
    "assets",
    "config",
    "crates",
    "docs",
    "fixtures",
    "third_party",
    "xtask",
];
const SOURCE_FILES: &[&str] = &[
    "Cargo.lock",
    "Cargo.toml",
    "LICENSE",
    "deny.toml",
    "rust-toolchain.toml",
];

pub(crate) fn run(args: &[String]) -> Result {
    let package = selected_package(args)?;
    let workspace_root = root().canonicalize()?;
    let tools = llvm_tools()?;
    let run_id = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let scratch = run_directory(&workspace_root.join("target"), &run_id)?;
    let reports = run_directory(&workspace_root.join("reports"), &run_id)?;
    eprintln!("Coverage working files: {}", scratch.display());
    eprintln!("Coverage reports: {}", reports.display());

    collect(&workspace_root, &scratch, &reports, package, &tools)?;
    fs::remove_dir_all(scratch)?;
    println!(
        "Coverage report: {}",
        reports.join("html/index.html").display()
    );
    Ok(())
}

fn selected_package(args: &[String]) -> Result<Option<&str>> {
    match args {
        [] => Ok(None),
        [flag, name]
            if flag == "--package"
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)) =>
        {
            Ok(Some(name))
        }
        _ => Err("expected coverage [--package <workspace-package>]".into()),
    }
}

struct LlvmTools {
    host: String,
    compiler: PathBuf,
    cov: PathBuf,
    profdata: PathBuf,
}

fn llvm_tools() -> Result<LlvmTools> {
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let version = output(Command::new(&rustc).arg("-vV"))?;
    let config = json_file("config/tools.json")?;
    let pinned = config["rust"]
        .as_str()
        .ok_or("missing pinned Rust version")?;
    if version
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        != Some(pinned)
    {
        return Err(format!("coverage requires the pinned Rust toolchain {pinned}").into());
    }
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .ok_or("rustc did not report a host")?;
    let sysroot = output(Command::new(rustc).args(["--print", "sysroot"]))?;
    let sysroot = Path::new(sysroot.trim());
    let bin = sysroot.join("lib/rustlib").join(host).join("bin");
    let tool = |name| -> Result<PathBuf> {
        let path = bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        if !path.is_file() {
            return Err(format!("pinned {name} is missing; install the llvm-tools-preview component for Rust {pinned}").into());
        }
        Ok(path)
    };
    Ok(LlvmTools {
        host: host.to_owned(),
        compiler: sysroot
            .join("bin")
            .join(format!("rustc{}", env::consts::EXE_SUFFIX)),
        cov: tool("llvm-cov")?,
        profdata: tool("llvm-profdata")?,
    })
}

fn run_directory(parent: &Path, run_id: &str) -> Result<PathBuf> {
    fs::create_dir_all(parent)?;
    if parent.canonicalize()? != parent {
        return Err(format!("coverage output must stay inside {}", parent.display()).into());
    }
    let base = parent.join("coverage");
    match fs::create_dir(&base) {
        Ok(()) => (),
        Err(error)
            if error.kind() == ErrorKind::AlreadyExists
                && fs::symlink_metadata(&base)?.is_dir() => {}
        Err(error) => return Err(error.into()),
    }
    let run = base.join(run_id);
    fs::create_dir(&run)?;
    Ok(run)
}

fn collect(
    root: &Path,
    scratch: &Path,
    reports: &Path,
    package: Option<&str>,
    tools: &LlvmTools,
) -> Result {
    // Cargo runs test harnesses with the package root as their cwd. A real
    // native fixture may clear its environment, including LLVM_PROFILE_FILE.
    // Copy sources so its compiler-default profile stays in this run as well.
    let workspace = scratch.join("workspace");
    fs::create_dir(&workspace)?;
    for path in SOURCE_DIRECTORIES.iter().chain(SOURCE_FILES) {
        copy_source(&root.join(path), &workspace.join(path))?;
    }
    let profiles = scratch.join("profiles");
    fs::create_dir(&profiles)?;
    let build = scratch.join("build");
    let fixtures = match package {
        None | Some("cate-engine" | "cate-desktop" | "xtask") => testing::native_fixtures(
            &workspace,
            Some(&scratch.join("fixtures")),
            package != Some("xtask"),
        )?,
        _ => Default::default(),
    };
    let cargo_test = || {
        let mut command = cargo();
        command
            .args([
                "test",
                "--locked",
                "--lib",
                "--tests",
                "--target",
                &tools.host,
            ])
            .arg("--manifest-path")
            .arg(workspace.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&build)
            .env("CARGO_BUILD_BUILD_DIR", &build)
            .env("CARGO_ENCODED_RUSTFLAGS", "-C\u{1f}instrument-coverage")
            .env("LLVM_PROFILE_FILE", profiles.join("cate-%m-%p.profraw"))
            .env("CATE_BUILD_ID", "cate-test-fixture")
            .env("RUSTC", &tools.compiler)
            .envs(&fixtures);
        match package {
            Some(name) => command.args(["--package", name]),
            None => command.arg("--workspace"),
        };
        command
    };
    let objects = test_objects(cargo_test().arg("--no-run"), &build)?;
    let log_path = reports.join("tests.log");
    let log = File::create(&log_path)?;
    eprintln!("Test output: {}", log_path.display());
    crate::run(cargo_test().stdout(log.try_clone()?).stderr(log))?;
    let profile = merge_profiles(&tools.profdata, scratch, &workspace, &profiles)?;
    write_reports(&tools.cov, root, &workspace, reports, &objects, &profile)
}

fn test_objects(command: &mut Command, build: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut objects = BTreeSet::new();
    cargo_artifacts(command, |artifact| {
        if let Some(path) = artifact["executable"].as_str()
            && (artifact["profile"]["test"] == true
                || artifact["target"]["kind"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bin")))
        {
            let path = PathBuf::from(path);
            if !path.starts_with(build) || !path.is_file() {
                return Err("Cargo reported an invalid coverage executable".into());
            }
            objects.insert(path);
        }
        Ok(())
    })?;
    if objects.is_empty() {
        return Err("Cargo reported no coverage executables".into());
    }
    Ok(objects)
}

fn merge_profiles(
    tool: &Path,
    scratch: &Path,
    workspace: &Path,
    profiles: &Path,
) -> Result<PathBuf> {
    let manifest = scratch.join("profiles.txt");
    let mut raw = Vec::new();
    raw_profiles(profiles, &mut raw)?;
    raw_profiles(workspace, &mut raw)?;
    raw.sort_unstable();
    if raw.is_empty() {
        return Err("instrumented tests produced no LLVM profiles".into());
    }
    let mut list = File::create(&manifest)?;
    for path in raw {
        let path = path
            .strip_prefix(scratch)?
            .to_str()
            .ok_or("invalid profile path")?;
        if path.contains([',', '\r', '\n']) {
            return Err("profile path cannot be represented in the LLVM input list".into());
        }
        writeln!(list, "{path}")?;
    }
    drop(list);
    let profile = scratch.join("coverage.profdata");
    let status = Command::new(tool)
        .current_dir(scratch)
        .args(["merge", "--sparse", "--input-files"])
        .arg(manifest)
        .arg("-o")
        .arg(&profile)
        .status()?;
    if !status.success() {
        return Err(format!("LLVM profile merging failed ({status})").into());
    }

    Ok(profile)
}

fn write_reports(
    tool: &Path,
    root: &Path,
    workspace: &Path,
    reports: &Path,
    objects: &BTreeSet<PathBuf>,
    profile: &Path,
) -> Result {
    let cov = |mode: &str, options: &[&str]| {
        let mut report = Command::new(tool);
        report
            .arg(mode)
            .args(options)
            .arg("--instr-profile")
            .arg(profile)
            .arg("--compilation-dir")
            .arg(workspace);
        let mut objects = objects.iter();
        report.arg(
            objects
                .next()
                .expect("checked that coverage executables exist"),
        );
        for path in objects {
            report.arg("--object").arg(path);
        }
        report
            .arg("--sources")
            .arg(workspace.join("crates"))
            .arg(workspace.join("xtask"));
        report
    };
    let json = output(&mut cov("export", &["--summary-only"]))?;
    let mut report: Value = serde_json::from_str(&json)?;
    report_sources(&mut report, root, workspace)?;
    fs::write(
        reports.join("summary.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    let html = reports.join("html");
    let output_dir = html.to_str().ok_or("coverage report path must be UTF-8")?;
    crate::run(&mut cov(
        "show",
        &[
            "--format=html",
            "--show-line-counts-or-regions",
            "--output-dir",
            output_dir,
        ],
    ))?;
    if !reports.join("html/index.html").is_file() {
        return Err("LLVM did not generate the annotated coverage index".into());
    }
    Ok(())
}

fn report_sources(report: &mut Value, root: &Path, workspace: &Path) -> Result {
    let data = report["data"]
        .as_array_mut()
        .ok_or("LLVM report has no coverage data")?;
    if !data.iter().any(|entry| {
        entry["totals"]["regions"]["covered"]
            .as_u64()
            .is_some_and(|count| count > 0)
    }) {
        return Err("LLVM reported no executed workspace source regions".into());
    }
    for entry in data {
        let files = entry["files"]
            .as_array_mut()
            .ok_or("LLVM report has no files")?;
        for file in files {
            let name = file["filename"]
                .as_str()
                .ok_or("LLVM reported an invalid source filename")?;
            if let Ok(relative) = Path::new(name).strip_prefix(workspace) {
                file["filename"] = Value::String(
                    root.join(relative)
                        .to_str()
                        .ok_or("coverage source path must be UTF-8")?
                        .to_owned(),
                );
            }
        }
    }
    Ok(())
}

fn copy_source(from: &Path, to: &Path) -> Result {
    let kind = fs::symlink_metadata(from)?.file_type();
    if kind.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "profraw")
            {
                continue;
            }
            copy_source(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if kind.is_file() {
        fs::copy(from, to)?;
    } else {
        return Err(format!("unsupported coverage source entry {}", from.display()).into());
    }
    Ok(())
}

fn raw_profiles(directory: &Path, files: &mut Vec<PathBuf>) -> Result {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            raw_profiles(&path, files)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "profraw")
        {
            files.push(path);
        }
    }
    Ok(())
}
