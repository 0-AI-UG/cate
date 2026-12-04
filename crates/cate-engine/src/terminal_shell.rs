use crate::TrustedProcessSpec;
use cate_protocol::terminal_rpc as rpc;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

pub use rpc::{
    MAX_SHELL_CANDIDATES, ShellLaunchReply, ShellLaunchRequest, ShellRejection, ShellResolution,
    ShellSource,
};
/// Explicit runtime input. Arguments/environment deliberately have no Debug output.
#[derive(Clone)]
pub struct ShellCandidate {
    pub program: PathBuf,
    pub args: Vec<String>,
}
#[derive(Clone)]
pub struct TerminalShellProfile {
    pub preferred: Option<ShellCandidate>,
    pub fallbacks: Vec<ShellCandidate>,
    pub home: PathBuf,
    pub terminal_type: String,
    pub environment: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellProfileError {
    InvalidProfile,
    NoUsableShell,
}
impl std::fmt::Display for ShellProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidProfile => "invalid injected terminal shell profile",
            Self::NoUsableShell => "no usable shell among injected candidates",
        })
    }
}
impl std::error::Error for ShellProfileError {}
#[derive(Clone)]
pub(crate) struct ResolvedTerminalShell {
    pub resolution: ShellResolution,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
}
pub(crate) fn absolute(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|c| c == Component::ParentDir)
        && path
            .to_str()
            .is_some_and(|s| !s.contains('\0') && s.len() <= 4096)
}
fn reserved(key: &str) -> bool {
    matches!(
        key,
        "HOME" | "SHELL" | "TERM" | "CATE_SOCKET" | "CATE_TOKEN"
    )
}
fn foreign(key: &str) -> bool {
    key.starts_with("ELECTRON_") || key.starts_with("npm_") || key == "CATE_LOGIN_ENV_RESOLVED"
}
fn candidate(candidate: &ShellCandidate) -> Result<(), ShellRejection> {
    if !absolute(&candidate.program) {
        return Err(ShellRejection::InvalidPath);
    }
    if !candidate
        .program
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| matches!(n, "bash" | "zsh" | "sh" | "fish" | "dash" | "ksh"))
    {
        return Err(ShellRejection::Disallowed);
    }
    let metadata = std::fs::metadata(&candidate.program).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ShellRejection::Missing
        } else {
            ShellRejection::NotExecutable
        }
    })?;
    if !metadata.is_file() {
        return Err(ShellRejection::NotExecutable);
    }
    rustix::fs::accessat(
        rustix::fs::CWD,
        &candidate.program,
        rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::EACCESS,
    )
    .map_err(|_| ShellRejection::NotExecutable)
}
impl TerminalShellProfile {
    pub(crate) fn resolve(mut self) -> Result<ResolvedTerminalShell, ShellProfileError> {
        let count = usize::from(self.preferred.is_some()) + self.fallbacks.len();
        if count == 0
            || count > MAX_SHELL_CANDIDATES
            || !absolute(&self.home)
            || !std::fs::metadata(&self.home).is_ok_and(|m| m.is_dir())
            || self.terminal_type.is_empty()
            || self.terminal_type.len() > 64
            || !self
                .terminal_type
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            || self.environment.iter().any(|(k, v)| {
                reserved(k) || k.is_empty() || k.contains(['\0', '=']) || v.contains('\0')
            })
            || self.environment.len() > 123
        {
            return Err(ShellProfileError::InvalidProfile);
        }
        let candidates = self.preferred.iter().chain(self.fallbacks.iter());
        let mut bytes = self
            .environment
            .iter()
            .try_fold(0usize, |n, (k, v)| {
                n.checked_add(k.len())?.checked_add(v.len())
            })
            .ok_or(ShellProfileError::InvalidProfile)?;
        for candidate in candidates {
            if candidate.args.len() > 256 || candidate.args.iter().any(|a| a.contains('\0')) {
                return Err(ShellProfileError::InvalidProfile);
            }
            bytes = candidate
                .args
                .iter()
                .try_fold(bytes, |n, a| n.checked_add(a.len()))
                .ok_or(ShellProfileError::InvalidProfile)?;
        }
        if bytes > rpc::MAX_LAUNCH_BYTES {
            return Err(ShellProfileError::InvalidProfile);
        }
        let preferred_rejection = self.preferred.as_ref().and_then(|c| candidate(c).err());
        let (chosen, source) = if let Some(preferred) = self
            .preferred
            .as_ref()
            .filter(|_| preferred_rejection.is_none())
        {
            (preferred, ShellSource::Preferred)
        } else {
            self.fallbacks
                .iter()
                .enumerate()
                .find(|(_, c)| candidate(c).is_ok())
                .map(|(index, c)| (c, ShellSource::Fallback { index: index as u8 }))
                .ok_or(ShellProfileError::NoUsableShell)?
        };
        let resolution = ShellResolution {
            program: cate_protocol::file_rpc::FilePath::Utf8(
                chosen
                    .program
                    .to_str()
                    .ok_or(ShellProfileError::InvalidProfile)?
                    .into(),
            ),
            source,
            preferred_rejection,
        };
        self.environment.retain(|k, _| !foreign(k));
        self.environment.insert(
            "HOME".into(),
            self.home
                .to_str()
                .ok_or(ShellProfileError::InvalidProfile)?
                .into(),
        );
        self.environment.insert(
            "SHELL".into(),
            chosen
                .program
                .to_str()
                .ok_or(ShellProfileError::InvalidProfile)?
                .into(),
        );
        self.environment.insert("TERM".into(), self.terminal_type);
        let spec = TrustedProcessSpec {
            program: chosen.program.clone(),
            args: chosen.args.iter().map(Into::into).collect(),
            environment: self
                .environment
                .iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        };
        if !spec.valid() {
            return Err(ShellProfileError::InvalidProfile);
        }
        Ok(ResolvedTerminalShell {
            resolution,
            args: chosen.args.clone(),
            environment: self.environment,
        })
    }
}
impl ResolvedTerminalShell {
    pub(crate) fn environment(&self) -> &BTreeMap<String, String> {
        &self.environment
    }
    /// This shell with the workspace default shell `program` preferred when
    /// it is usable. A rejected program keeps this shell and reports why.
    pub(crate) fn preferring(&self, program: Option<&Path>) -> Self {
        let mut shell = self.clone();
        let Some(program) = program else {
            return shell;
        };
        let preferred = ShellCandidate {
            program: program.to_owned(),
            args: self.args.clone(),
        };
        match (candidate(&preferred), program.to_str()) {
            (Ok(()), Some(path)) => {
                shell.resolution = ShellResolution {
                    program: cate_protocol::file_rpc::FilePath::Utf8(path.into()),
                    source: ShellSource::Preferred,
                    preferred_rejection: None,
                };
                shell.environment.insert("SHELL".into(), path.into());
            }
            (Ok(()), None) => {
                shell.resolution.preferred_rejection = Some(ShellRejection::InvalidPath)
            }
            (Err(rejection), _) => shell.resolution.preferred_rejection = Some(rejection),
        }
        shell
    }
    pub(crate) fn capture_spec(&self, args: Vec<String>) -> TrustedProcessSpec {
        let program = match &self.resolution.program {
            cate_protocol::file_rpc::FilePath::Utf8(path) => PathBuf::from(path),
            _ => unreachable!("resolved UTF-8 shell profile"),
        };
        TrustedProcessSpec {
            program,
            args: args.into_iter().map(Into::into).collect(),
            environment: self
                .environment
                .iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }
    pub(crate) fn merge_login(&mut self, captured: BTreeMap<String, String>) -> Result<u16, ()> {
        if captured.len() > 128 || captured.get("PATH").is_none_or(|p| p.is_empty()) {
            return Err(());
        }
        let mut environment = self.environment.clone();
        let mut applied = 0u16;
        for (key, value) in captured {
            if !reserved(&key) && !foreign(&key) {
                environment.insert(key, value);
                applied += 1;
            }
        }
        if environment.len() > 126 {
            return Err(());
        }
        let spec = TrustedProcessSpec {
            program: PathBuf::from("/bin/sh"),
            args: self.args.iter().map(Into::into).collect(),
            environment: environment
                .iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        };
        if !spec.valid() {
            return Err(());
        }
        self.environment = environment;
        Ok(applied)
    }
    pub(crate) fn process_spec(&self) -> Result<TrustedProcessSpec, ShellProfileError> {
        let cate_protocol::file_rpc::FilePath::Utf8(program) = &self.resolution.program else {
            return Err(ShellProfileError::InvalidProfile);
        };
        Ok(TrustedProcessSpec {
            program: PathBuf::from(program),
            args: self.args.iter().map(std::ffi::OsString::from).collect(),
            environment: self
                .environment
                .iter()
                .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
                .collect(),
        })
    }
    pub fn request(&self, request: ShellLaunchRequest) -> rpc::LaunchRequest {
        rpc::LaunchRequest {
            session: request.session,
            operation: request.operation,
            program: self.resolution.program.clone(),
            args: self.args.clone(),
            environment: self.environment.clone(),
            size: request.size,
            history_lines: request.history_lines,
            palette: request.palette,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    fn profile(root: &Path) -> TerminalShellProfile {
        TerminalShellProfile {
            preferred: None,
            fallbacks: vec![ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }],
            home: root.to_owned(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::new(),
        }
    }
    #[test]
    fn shell_candidates_validate_real_files_and_report_explicit_fallbacks() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let path = root.join("zsh");
        let mut p = profile(root);
        p.preferred = Some(ShellCandidate {
            program: path.clone(),
            args: vec![],
        });
        let r = p.clone().resolve().unwrap();
        assert_eq!(
            r.resolution.preferred_rejection,
            Some(ShellRejection::Missing)
        );
        assert_eq!(r.resolution.source, ShellSource::Fallback { index: 0 });
        fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            p.clone().resolve().unwrap().resolution.preferred_rejection,
            Some(ShellRejection::NotExecutable)
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            p.clone().resolve().unwrap().resolution.source,
            ShellSource::Preferred
        );
        p.preferred.as_mut().unwrap().program = root.join("not-a-shell");
        assert_eq!(
            p.clone().resolve().unwrap().resolution.preferred_rejection,
            Some(ShellRejection::Disallowed)
        );
        p.preferred.as_mut().unwrap().program = "relative/sh".into();
        assert_eq!(
            p.clone().resolve().unwrap().resolution.preferred_rejection,
            Some(ShellRejection::InvalidPath)
        );
        p.fallbacks.clear();
        assert!(matches!(p.resolve(), Err(ShellProfileError::NoUsableShell)));
    }

    #[test]
    fn legacy_shell_resolver_skips_empty_and_missing_candidates_in_order() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let bash = root.join("bash");
        let sh = root.join("sh");
        let mut profile = profile(root);
        profile.preferred = Some(ShellCandidate {
            program: PathBuf::new(),
            args: vec![],
        });
        profile.fallbacks = [bash.as_path(), sh.as_path()]
            .into_iter()
            .map(|program| ShellCandidate {
                program: program.to_owned(),
                args: vec![],
            })
            .collect();
        fs::write(&sh, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&sh, fs::Permissions::from_mode(0o700)).unwrap();
        let fallback = profile.clone().resolve().unwrap().resolution;
        assert_eq!(fallback.source, ShellSource::Fallback { index: 1 });
        assert_eq!(
            fallback.preferred_rejection,
            Some(ShellRejection::InvalidPath)
        );
        assert_eq!(
            fallback.program,
            cate_protocol::file_rpc::FilePath::Utf8(sh.to_str().unwrap().into())
        );

        fs::write(&bash, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&bash, fs::Permissions::from_mode(0o700)).unwrap();
        profile.preferred.as_mut().unwrap().program = root.join("zsh");
        let fallback = profile.resolve().unwrap().resolution;
        assert_eq!(fallback.source, ShellSource::Fallback { index: 0 });
        assert_eq!(fallback.preferred_rejection, Some(ShellRejection::Missing));
        assert_eq!(
            fallback.program,
            cate_protocol::file_rpc::FilePath::Utf8(bash.to_str().unwrap().into())
        );
    }

    #[test]
    fn shell_profiles_bound_private_input_and_own_home_shell_term_without_global_mutation() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let mut p = profile(root);
        p.environment = BTreeMap::from([
            ("ELECTRON_RUN_AS_NODE".into(), "1".into()),
            ("npm_test".into(), "foreign".into()),
            ("CATE_LOGIN_ENV_RESOLVED".into(), "1".into()),
            ("EXPLICIT".into(), "value".into()),
        ]);
        let resolved = p.clone().resolve().unwrap();
        assert_eq!(resolved.environment["HOME"], root.to_str().unwrap());
        assert_eq!(resolved.environment["SHELL"], "/bin/sh");
        assert_eq!(resolved.environment["TERM"], "xterm-256color");
        assert_eq!(resolved.environment["EXPLICIT"], "value");
        assert_eq!(resolved.environment.len(), 4);
        for key in ["HOME", "SHELL", "TERM", "CATE_SOCKET", "CATE_TOKEN"] {
            let mut invalid = p.clone();
            invalid.environment.insert(key.into(), "override".into());
            assert!(matches!(
                invalid.resolve(),
                Err(ShellProfileError::InvalidProfile)
            ));
        }
        p.home = root.join("missing");
        assert!(matches!(
            p.resolve(),
            Err(ShellProfileError::InvalidProfile)
        ));
        let mut p = profile(root);
        p.fallbacks = vec![p.fallbacks[0].clone(); MAX_SHELL_CANDIDATES + 1];
        assert!(matches!(
            p.resolve(),
            Err(ShellProfileError::InvalidProfile)
        ));
        let mut p = profile(root);
        p.fallbacks[0].args = vec!["x".repeat(rpc::MAX_LAUNCH_BYTES + 1)];
        assert!(matches!(
            p.resolve(),
            Err(ShellProfileError::InvalidProfile)
        ));
        let mut p = profile(root);
        p.terminal_type = "bad\nterminal".into();
        assert!(matches!(
            p.resolve(),
            Err(ShellProfileError::InvalidProfile)
        ));
    }
    #[test]
    fn frozen_shell_plans_do_not_reresolve_files_or_convert_non_utf8_paths_lossily() {
        use std::os::unix::ffi::OsStringExt;
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let root = fixture.root();
        let mut p = profile(root);
        let absent = root.join("sh");
        p.preferred = Some(ShellCandidate {
            program: absent.clone(),
            args: vec![],
        });
        let frozen = p.clone().resolve().unwrap();
        fs::write(&absent, b"#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&absent, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(frozen.resolution.source, ShellSource::Fallback { index: 0 });
        assert_eq!(
            p.resolve().unwrap().resolution.source,
            ShellSource::Preferred
        );
        let path = root.join(std::ffi::OsString::from_vec(vec![b'h', 0xff]));
        let mut invalid = profile(root);
        invalid.home = path;
        assert!(matches!(
            invalid.resolve(),
            Err(ShellProfileError::InvalidProfile)
        ));
    }
}

#[cfg(test)]
mod login_merge_tests {
    use super::*;
    #[test]
    fn login_merge_is_atomic_and_preserves_owned_names_without_publishing_private_values() {
        let fixture = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let mut shell = TerminalShellProfile {
            preferred: Some(ShellCandidate {
                program: "/bin/sh".into(),
                args: vec![],
            }),
            fallbacks: vec![],
            home: fixture.root().to_owned(),
            terminal_type: "xterm-256color".into(),
            environment: BTreeMap::from([("PATH".into(), "/base".into())]),
        }
        .resolve()
        .unwrap();
        let original = shell.environment.clone();
        let mut too_many = BTreeMap::from([("PATH".into(), "/new".into())]);
        for n in 0..126 {
            too_many.insert(format!("V{n}"), "value".into());
        }
        assert!(shell.merge_login(too_many).is_err());
        assert_eq!(shell.environment, original);
        assert!(shell.merge_login(BTreeMap::new()).is_err());
        assert_eq!(shell.environment, original);
        let captured = BTreeMap::from([
            ("PATH".into(), "/login".into()),
            ("VALUE".into(), "a=b\nπ".into()),
            ("HOME".into(), "/override".into()),
            ("SHELL".into(), "/override/sh".into()),
            ("TERM".into(), "override".into()),
            ("CATE_TOKEN".into(), "private-fixture".into()),
            ("CATE_SOCKET".into(), "/override/socket".into()),
            ("ELECTRON_RUN_AS_NODE".into(), "1".into()),
            ("npm_test".into(), "1".into()),
            ("CATE_LOGIN_ENV_RESOLVED".into(), "1".into()),
        ]);
        assert_eq!(shell.merge_login(captured).unwrap(), 2);
        assert_eq!(shell.environment["PATH"], "/login");
        assert_eq!(shell.environment["VALUE"], "a=b\nπ");
        for key in ["HOME", "SHELL", "TERM"] {
            assert_eq!(shell.environment[key], original[key]);
        }
        assert_eq!(shell.environment.len(), 5);
        let metadata = serde_json::to_string(&shell.resolution).unwrap();
        assert!(!metadata.contains("private-fixture"));
        assert!(!metadata.contains("VALUE"));
    }
}
