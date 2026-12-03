use super::{error, unverifiable};
use cate_protocol::{RpcError, RpcErrorCode};
use gix::{actor::Signature, bstr::BString, config::File as GitConfig};
use rustix::{
    fs::{Mode, OFlags, open, openat},
    io::Errno,
    process::geteuid,
};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

const CONFIG_NAME: &str = "git-config";
const MAX_CONFIG_BYTES: u64 = 64 * 1024;
const NAME: &str = "user.name";
const EMAIL: &str = "user.email";
const SIGNING: &str = "commit.gpgSign";
const SIGNING_FORMAT: &str = "gpg.format";
const SIGNING_KEY: &str = "user.signingkey";
const OPENPGP_PROGRAM: &str = "gpg.openpgp.program";
const LEGACY_GPG_PROGRAM: &str = "gpg.program";
const X509_PROGRAM: &str = "gpg.x509.program";
pub(super) const SIGNING_KEY_NAME: &str = "git-signing-key";

#[derive(Debug)]
pub(super) enum CommitSigning<'a> {
    Ssh {
        device: &'a Path,
    },
    OpenPgp {
        device: &'a Path,
        program: PathBuf,
        fingerprint: &'a str,
    },
    X509 {
        device: &'a Path,
        program: PathBuf,
        fingerprint: &'a str,
    },
}

pub(crate) struct GitIdentity {
    fields: Option<Fields>,
    device: PathBuf,
}

#[derive(Default)]
struct Fields {
    name: Option<BString>,
    email: Option<BString>,
    signing: Option<Result<bool, ()>>,
    signing_format: Option<BString>,
    signing_key: Option<BString>,
    openpgp_program: Option<BString>,
    x509_program: Option<BString>,
}

impl GitIdentity {
    pub(crate) fn load(device_directory: &Path) -> Self {
        Self {
            fields: Self::read(device_directory).ok(),
            device: device_directory.to_owned(),
        }
    }

    fn read(device_directory: &Path) -> io::Result<Fields> {
        let directory = match open(
            device_directory,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(directory) => File::from(directory),
            Err(Errno::NOENT) => return Ok(Fields::default()),
            Err(cause) => return Err(cause.into()),
        };
        let file = match openat(
            &directory,
            CONFIG_NAME,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(file) => File::from(file),
            Err(Errno::NOENT) => return Ok(Fields::default()),
            Err(cause) => return Err(cause.into()),
        };
        let owner = directory.metadata()?;
        let metadata = file.metadata()?;
        let uid = geteuid().as_raw();
        if owner.uid() != uid
            || owner.mode() & 0o7777 != 0o700
            || !metadata.is_file()
            || metadata.uid() != uid
            || metadata.mode() & 0o7777 != 0o600
            || metadata.nlink() != 1
            || metadata.len() > MAX_CONFIG_BYTES
        {
            return Err(invalid_config());
        }
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(invalid_config());
        }
        let config = parse(&bytes)?;
        Ok(Fields {
            name: config.string_implicit(NAME).map(Option::unwrap_or_default),
            email: config.string_implicit(EMAIL).map(Option::unwrap_or_default),
            signing: config.boolean(SIGNING).map_err(|_| ()).transpose(),
            signing_format: config
                .string_implicit(SIGNING_FORMAT)
                .map(Option::unwrap_or_default),
            signing_key: config
                .string_implicit(SIGNING_KEY)
                .map(Option::unwrap_or_default),
            openpgp_program: [OPENPGP_PROGRAM, LEGACY_GPG_PROGRAM]
                .into_iter()
                .find_map(|key| config.string_implicit(key).map(Option::unwrap_or_default)),
            x509_program: config
                .string_implicit(X509_PROGRAM)
                .map(Option::unwrap_or_default),
        })
    }

    pub(super) fn signature(
        &self,
        repo: &gix::Repository,
    ) -> Result<(Signature, Option<CommitSigning<'_>>), RpcError> {
        let (signature, mut signing) = self.resolve(repo.config_snapshot().plumbing())?;
        if let Some(CommitSigning::OpenPgp { program, .. } | CommitSigning::X509 { program, .. }) =
            &mut signing
        {
            let executable = program
                .canonicalize()
                .map_err(|_| signing_error("the host Git signing program is unavailable"))?;
            if repo
                .workdir()
                .is_some_and(|root| executable.starts_with(root))
            {
                return Err(signing_error(
                    "the host Git signer must be outside the checkout",
                ));
            }
            *program = executable;
        }
        Ok((signature, signing))
    }

    fn resolve(
        &self,
        local: &GitConfig,
    ) -> Result<(Signature, Option<CommitSigning<'_>>), RpcError> {
        let host = self.fields.as_ref().ok_or_else(|| {
            error(
                RpcErrorCode::Conflict,
                "the host Git identity configuration could not be read",
            )
        })?;
        let signing = local.boolean(SIGNING).map_err(|_| ()).transpose();
        let signing_requested = signing
            .or(host.signing)
            .transpose()
            .map_err(|_| unverifiable())?
            == Some(true);
        let setting = |key, fallback: &Option<BString>| {
            local
                .string_implicit(key)
                .map(Option::unwrap_or_default)
                .or_else(|| fallback.clone())
        };
        let signing = if signing_requested {
            let format = setting(SIGNING_FORMAT, &host.signing_format);
            let key = setting(SIGNING_KEY, &host.signing_key);
            if format
                .as_ref()
                .is_some_and(|value| value.eq_ignore_ascii_case(b"ssh"))
            {
                if let Some(value) = key {
                    let key = OsStr::from_bytes(value.as_ref());
                    if key != OsStr::new(SIGNING_KEY_NAME)
                        && key != self.device.join(SIGNING_KEY_NAME).as_os_str()
                    {
                        return Err(signing_error(
                            "Git commit signing requires the host device signing key",
                        ));
                    }
                }
                Some(CommitSigning::Ssh {
                    device: &self.device,
                })
            } else if format
                .as_ref()
                .is_none_or(|value| value.eq_ignore_ascii_case(b"openpgp"))
            {
                let (program, fingerprint) = pinned_signer(
                    local,
                    host.openpgp_program.as_ref(),
                    &[OPENPGP_PROGRAM, LEGACY_GPG_PROGRAM],
                    host.signing_key.as_ref(),
                    key.as_ref(),
                    &[40, 64],
                )?;
                Some(CommitSigning::OpenPgp {
                    device: &self.device,
                    program,
                    fingerprint,
                })
            } else if format
                .as_ref()
                .is_some_and(|value| value.eq_ignore_ascii_case(b"x509"))
            {
                let (program, fingerprint) = pinned_signer(
                    local,
                    host.x509_program.as_ref(),
                    &[X509_PROGRAM],
                    host.signing_key.as_ref(),
                    key.as_ref(),
                    &[40],
                )?;
                Some(CommitSigning::X509 {
                    device: &self.device,
                    program,
                    fingerprint,
                })
            } else {
                return Err(signing_error(
                    "Git commit signing supports SSH, OpenPGP, and X.509",
                ));
            }
        } else {
            None
        };
        let identity = |key, fallback: &Option<BString>| {
            setting(key, fallback)
                .filter(valid_identity)
                .ok_or_else(|| {
                    error(
                        RpcErrorCode::Conflict,
                        "configure Git user.name and user.email in the repository or host device git-config",
                    )
                })
        };
        Ok((
            Signature {
                name: identity(NAME, &host.name)?,
                email: identity(EMAIL, &host.email)?,
                time: gix::date::Time::now_local_or_utc(),
            },
            signing,
        ))
    }
}

fn pinned_signer<'a>(
    local: &GitConfig,
    configured: Option<&BString>,
    program_keys: &[&str],
    host_key: Option<&'a BString>,
    selected_key: Option<&BString>,
    fingerprint_lengths: &[usize],
) -> Result<(PathBuf, &'a str), RpcError> {
    let missing =
        || signing_error("Git commit signing requires a host program and full key fingerprint");
    let configured = configured.ok_or_else(missing)?;
    let program = Path::new(OsStr::from_bytes(configured.as_ref()));
    let fingerprint = host_key
        .and_then(|key| std::str::from_utf8(key.as_ref()).ok())
        .filter(|key| {
            fingerprint_lengths.contains(&key.len())
                && key.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .ok_or_else(missing)?;
    if !program.is_absolute() {
        return Err(missing());
    }
    if program_keys.iter().any(|key| {
        local
            .string_implicit(*key)
            .is_some_and(|value| value.as_ref() != Some(configured))
    }) {
        return Err(signing_error(
            "Git signing requires the host-configured program",
        ));
    }
    if !selected_key.is_some_and(|key| key.eq_ignore_ascii_case(fingerprint.as_bytes())) {
        return Err(signing_error(
            "Git signing requires the host key fingerprint",
        ));
    }
    Ok((program.to_owned(), fingerprint))
}

fn signing_error(message: &str) -> RpcError {
    error(RpcErrorCode::Conflict, message)
}

fn valid_identity(value: &BString) -> bool {
    let bytes: &[u8] = value.as_ref();
    bytes.len() <= 512
        && !bytes.iter().all(u8::is_ascii_whitespace)
        && bytes
            .iter()
            .all(|byte| !byte.is_ascii_control() && !matches!(byte, b'<' | b'>'))
}

fn parse(bytes: &[u8]) -> io::Result<GitConfig> {
    GitConfig::from_bytes_no_includes(
        bytes,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(|_| invalid_config())
}

fn invalid_config() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid host Git identity configuration",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

    fn write_config(directory: &Path, bytes: &[u8]) {
        File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(directory.join(CONFIG_NAME))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    #[test]
    fn repository_keys_override_host_defaults_and_signing_policy_individually() {
        let fixture = TestRun::new().unwrap();
        write_config(
            fixture.root(),
            b"[user]\nname = Machine\nemail = machine@example.test\n[commit]\ngpgSign\n",
        );
        let identity = GitIdentity::load(fixture.root());
        let unsigned = b"[user]\nname = Repository\n[commit]\ngpgSign = false\n";
        let (signature, signing_device) = identity.resolve(&parse(unsigned).unwrap()).unwrap();
        assert_eq!(signature.name, BString::from("Repository"));
        assert_eq!(signature.email, BString::from("machine@example.test"));
        assert!(signing_device.is_none());
        for local in [
            b"[user]\nname = Repository\n".as_slice(),
            b"[user]\nname\n[commit]\ngpgSign = false\n",
            b"[user]\nname = \"\"\n[commit]\ngpgSign = false\n",
        ] {
            assert_eq!(
                identity.resolve(&parse(local).unwrap()).unwrap_err().code,
                RpcErrorCode::Conflict,
            );
        }
    }

    #[test]
    fn missing_config_uses_local_identity_and_linked_or_unsafe_input_is_refused() {
        let fixture = TestRun::new().unwrap();
        let local = parse(b"[user]\nname = Repository\nemail = repo@example.test\n").unwrap();
        let set_directory_mode = |mode| {
            std::fs::set_permissions(fixture.root(), std::fs::Permissions::from_mode(mode))
                .unwrap();
        };
        set_directory_mode(0o755);
        assert!(GitIdentity::load(fixture.root()).resolve(&local).is_ok());
        write_config(fixture.root(), b"[user]\nname = Machine\n");
        assert!(GitIdentity::load(fixture.root()).resolve(&local).is_err());
        set_directory_mode(0o700);
        let path = fixture.root().join(CONFIG_NAME);
        let alias = fixture.root().join("alias");
        std::fs::hard_link(&path, &alias).unwrap();
        assert!(GitIdentity::load(fixture.root()).resolve(&local).is_err());
        std::fs::remove_file(&path).unwrap();
        symlink(&alias, &path).unwrap();
        assert!(GitIdentity::load(fixture.root()).resolve(&local).is_err());
        std::fs::remove_file(&path).unwrap();
        write_config(fixture.root(), b"[user]\nname = Machine\n");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(GitIdentity::load(fixture.root()).resolve(&local).is_err());
    }
}
