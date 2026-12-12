use super::{GitHubOrigin, error};
use cate_protocol::{RpcError, RpcErrorCode};
use reqwest::{Url, header::HeaderValue};
use rustix::fs::{Mode, OFlags, open, openat};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Stdio},
};
use zeroize::Zeroizing;

const MAX_FILE_BYTES: u64 = 2048;
// The entire helper response fits in the minimum Unix atomic pipe write.
const MAX_TOKEN_BYTES: usize = 448;

/// Runs the Git named by the first argument.
pub(crate) const GIT_AUTH_WRAPPER: &str = r#"exec 3<&0; exec </dev/null; exec "$@""#;
const GIT_HELPER: &str = r#"!f() {
    [ "$1" = get ] || return 0;
    protocol= host= path=
    while IFS= read -r line && [ -n "$line" ]; do
        case "$line" in
            protocol=*) protocol=${line#protocol=} ;;
            host=*) host=${line#host=} ;;
            path=*) path=${line#path=} ;;
        esac
    done
    if [ "$protocol" = https ] && [ "$host" = github.com ] &&
        [ -n "$CATE_GIT_CREDENTIAL_PATH" ] && [ "$path" = "$CATE_GIT_CREDENTIAL_PATH" ]; then
        /bin/cat <&3
    fi;
}; f"#;

pub(crate) struct GitHubCredential {
    origin: GitHubOrigin,
    token: Zeroizing<String>,
}

impl std::fmt::Debug for GitHubCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GitHubCredential")
            .finish_non_exhaustive()
    }
}

impl GitHubCredential {
    pub(crate) fn from_file(path: &Path, workspace: &Path) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "invalid private GitHub credential file",
            )
        };
        if !path.is_absolute() || path.starts_with(workspace) || path.canonicalize()? != path {
            return Err(invalid());
        }
        let parent = path.parent().ok_or_else(invalid)?;
        let directory = open(
            parent,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut file = File::from(openat(
            &directory,
            path.file_name().ok_or_else(invalid)?,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = file.metadata()?;
        let named = fs::symlink_metadata(path)?;
        if path.canonicalize()? != path
            || !metadata.is_file()
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o7777 != 0o600
            || metadata.nlink() != 1
            || (metadata.dev(), metadata.ino()) != (named.dev(), named.ino())
        {
            return Err(invalid());
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_FILE_BYTES as usize + 1));
        Read::by_ref(&mut file)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(invalid());
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input<'a> {
            repository: &'a str,
            token: &'a str,
        }
        let input: Input<'_> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let origin = GitHubOrigin::parse_name(input.repository).ok_or_else(invalid)?;
        if !(1..=MAX_TOKEN_BYTES).contains(&input.token.len())
            || !input
                .token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        {
            return Err(invalid());
        }
        Ok(Self {
            origin,
            token: Zeroizing::new(input.token.to_owned()),
        })
    }

    pub(crate) fn applies_to(&self, origin: &GitHubOrigin) -> bool {
        &self.origin == origin
    }

    pub(crate) fn https_remote_for(&self, url: &Url) -> Option<String> {
        if url.scheme() != "https"
            || url.host_str() != Some("github.com")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let path = url.path().strip_prefix('/')?;
        let origin = GitHubOrigin::parse_name(path.strip_suffix(".git").unwrap_or(path))?;
        self.applies_to(&origin).then(|| self.https_remote())
    }

    fn https_remote(&self) -> String {
        format!("https://github.com/{}.git", self.origin.0)
    }

    pub(super) fn api_authorization(&self, origin: &GitHubOrigin) -> Option<HeaderValue> {
        if !self.applies_to(origin) {
            return None;
        }
        let mut bytes = Zeroizing::new(b"Bearer ".to_vec());
        bytes.extend_from_slice(self.token.as_bytes());
        let mut header = HeaderValue::from_bytes(&bytes).expect("validated GitHub token");
        header.set_sensitive(true);
        Some(header)
    }

    /// Prepare authenticated Git with the fixed wrapper. The helper consumes the
    /// one-shot anonymous channel during `get`, so `store` retains nothing.
    pub(crate) fn configure_git(
        &self,
        command: &mut Command,
        exact_remote: &str,
    ) -> Result<(), RpcError> {
        // Git asks for exactly the path this address has.
        let path = Url::parse(exact_remote)
            .ok()
            .filter(|url| self.https_remote_for(url).is_some())
            .map(|url| url.path().trim_start_matches('/').to_owned())
            .ok_or_else(|| {
                error(
                    RpcErrorCode::Unauthorized,
                    "GitHub credential does not match the checkout origin",
                )
            })?;
        let failed = |_| {
            error(
                RpcErrorCode::Internal,
                "could not supply private Git credentials",
            )
        };
        let (reader, mut writer) = io::pipe().map_err(failed)?;
        let prefix = b"username=x-access-token\npassword=";
        let mut response = Zeroizing::new(Vec::with_capacity(prefix.len() + self.token.len() + 2));
        response.extend_from_slice(prefix);
        response.extend_from_slice(self.token.as_bytes());
        response.extend_from_slice(b"\n\n");
        writer.write_all(&response).map_err(failed)?;
        drop(writer);
        command
            .stdin(Stdio::from(reader))
            .env("CATE_GIT_CREDENTIAL_PATH", path)
            .args(["-c", "credential.useHttpPath=true", "-c"])
            .arg(format!("credential.{exact_remote}.helper={GIT_HELPER}"));
        Ok(())
    }
}
