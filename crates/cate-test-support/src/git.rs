use std::{fs, path::Path, process::Command};

/// Make `folder` a repository with one commit of all that is in it, except of
/// what the ignore patterns `unseen` name: files that a fixture talks with.
pub fn commit_all(folder: &Path, unseen: &[&str]) {
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .current_dir(folder)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["-c", "user.name=Cate fixture"])
            .args(["-c", "user.email=fixture@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("Git starts");
        let problem = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {problem}");
    };
    git(&["init", "-q", "-b", "fixture"]);
    fs::write(folder.join(".git/info/exclude"), unseen.join("\n")).expect("ignore patterns");
    git(&["add", "-A"]);
    git(&["commit", "-q", "--allow-empty", "-m", "Baseline"]);
}
