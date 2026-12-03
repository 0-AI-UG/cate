use crate::Result;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const FILES: [&str; 2] = ["Cargo.lock", "assets/manifest.json"];

pub(crate) fn derive(root: &Path) -> Result<String> {
    if !git(root, &["rev-parse", "--show-prefix"])?
        .trim_ascii()
        .is_empty()
    {
        return Err("build identity requires the root of a Git worktree".into());
    }
    let revision = object_id(root, "HEAD^{commit}")?;
    ensure_clean(root)?;
    let tree = object_id(root, &format!("{revision}^{{tree}}"))?;
    let mut hash = Sha256::new();
    hash.update(b"cate-build-id-v1\0");
    for field in [revision.as_bytes(), tree.as_bytes()] {
        hash_field(&mut hash, field);
    }
    for path in FILES {
        let committed = git(root, &["cat-file", "blob", &format!("{revision}:{path}")])?;
        let selected = root.join(path);
        if !fs::symlink_metadata(&selected)?.is_file() || fs::read(&selected)? != committed {
            return Err(format!("build identity requires exact committed bytes for {path}").into());
        }
        hash_field(&mut hash, path.as_bytes());
        hash_field(&mut hash, &committed);
    }
    ensure_clean(root)?;
    if object_id(root, "HEAD^{commit}")? != revision {
        return Err("Git revision changed while deriving the build identity".into());
    }
    let digest: String = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(format!("src-{digest}"))
}

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

fn object_id(root: &Path, object: &str) -> Result<String> {
    let bytes = git(root, &["rev-parse", "--verify", object])?;
    let id = std::str::from_utf8(&bytes)?.trim();
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Git did not report a supported object ID".into());
    }
    Ok(id.to_owned())
}

fn ensure_clean(root: &Path) -> Result {
    let entries = git(root, &["ls-files", "-v", "-z"])?;
    if entries
        .split(|byte| *byte == 0)
        .any(|entry| !entry.is_empty() && !entry.starts_with(b"H "))
    {
        return Err("derived build IDs require a complete index without hidden changes".into());
    }
    let status = git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    if !status.is_empty() {
        return Err("derived build IDs require a clean Git worktree and index".into());
    }
    Ok(())
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let result = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .args([
            "--no-optional-locks",
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.ignoreStat=false",
        ])
        .args(args)
        .output()?;
    if !result.status.success() {
        return Err(format!("git {} failed ({})", args.join(" "), result.status).into());
    }
    Ok(result.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn derived_identity_tracks_commits_and_refuses_dirty_or_hidden_inputs() {
        let fixture = TestRun::new().unwrap();
        let root = fixture.root();
        git(root, &["init", "--quiet", "--template="]).unwrap();
        fs::create_dir(root.join("assets")).unwrap();
        fs::write(root.join("Cargo.lock"), b"initial lock\n").unwrap();
        fs::write(root.join("assets/manifest.json"), b"{}\n").unwrap();
        fs::write(root.join("engine.rs"), b"fn main() {}\n").unwrap();
        fs::create_dir_all(root.join("skills/cate-cli")).unwrap();
        fs::write(root.join("skills/cate-cli/SKILL.md"), b"# Cate CLI\n").unwrap();
        fs::write(root.join(".gitignore"), b"/target/\n").unwrap();
        commit(root);
        let original = derive(root).unwrap();
        assert_eq!(original, derive(root).unwrap());
        assert_eq!(original.len(), 68);
        assert!(original.starts_with("src-"));

        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("target/generated"), b"ignored output").unwrap();
        assert_eq!(original, derive(root).unwrap());
        fs::write(root.join("untracked.rs"), b"untracked source").unwrap();
        assert!(derive(root).unwrap_err().to_string().contains("clean Git"));
        fs::remove_file(root.join("untracked.rs")).unwrap();
        assert_eq!(original, derive(root).unwrap());

        git(root, &["update-index", "--assume-unchanged", "engine.rs"]).unwrap();
        assert!(
            derive(root)
                .unwrap_err()
                .to_string()
                .contains("complete index")
        );
        git(
            root,
            &["update-index", "--no-assume-unchanged", "engine.rs"],
        )
        .unwrap();

        fs::write(root.join("Cargo.lock"), b"updated lock\n").unwrap();
        assert!(derive(root).is_err());
        git(root, &["add", "Cargo.lock"]).unwrap();
        assert!(derive(root).is_err());
        commit(root);
        let updated_lock = derive(root).unwrap();
        assert_ne!(original, updated_lock);

        fs::write(root.join("assets/manifest.json"), b"{\"assets\":[]}\n").unwrap();
        commit(root);
        let updated_assets = derive(root).unwrap();
        assert_ne!(updated_lock, updated_assets);

        fs::write(
            root.join("engine.rs"),
            b"fn main() { println!(\"Cate\"); }\n",
        )
        .unwrap();
        commit(root);
        let updated_source = derive(root).unwrap();
        assert_ne!(updated_assets, updated_source);

        fs::write(
            root.join("skills/cate-cli/SKILL.md"),
            b"# Cate CLI\n\nUse the workspace CLI.\n",
        )
        .unwrap();
        commit(root);
        assert_ne!(updated_source, derive(root).unwrap());
    }

    fn commit(root: &Path) {
        git(root, &["add", "--all"]).unwrap();
        git(
            root,
            &[
                "-c",
                "user.name=Cate Test",
                "-c",
                "user.email=cate-test@example.invalid",
                "-c",
                "core.hooksPath=.git/hooks",
                "commit",
                "--quiet",
                "--no-gpg-sign",
                "-m",
                "Build input fixture",
            ],
        )
        .unwrap();
    }
}
