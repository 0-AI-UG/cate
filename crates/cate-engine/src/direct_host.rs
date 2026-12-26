//! Explicit process entry point for a manually hosted Direct invitation.

use cate_foundation::{fill_random, open_archive_directory};
use cate_protocol::pairing::DirectInvitation;
use rustix::fs::{AtFlags, Mode, OFlags, fchmod, linkat, openat, statat, unlinkat};
use std::{
    error::Error,
    fs::File,
    io::{self, Write},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
};

mod control;
pub(crate) use control::{Operation, run_control};

const EXPORT: &str = "invitation.txt";

#[derive(clap::Args)]
pub(crate) struct Options {
    /// Enable Direct QUIC workspace access as this machine user.
    #[arg(long)]
    direct_bind: Option<SocketAddr>,
    /// Issue an initial invitation, written as invitation.txt to this
    /// existing owner-private directory. Whoever redeems it gains workspace
    /// access as this machine user.
    #[arg(long, requires = "direct_bind")]
    direct_invitation_dir: Option<PathBuf>,
    /// Reachable IP to put in the invitation when the bind address differs.
    #[arg(long, requires = "direct_invitation_dir")]
    direct_advertise: Option<IpAddr>,
}

pub(crate) struct DirectHost {
    bind: SocketAddr,
    initial: Option<InitialInvitation>,
}

struct InitialInvitation {
    directory: File,
    advertised: Option<IpAddr>,
}

impl Options {
    pub(crate) fn prepare(&self) -> Result<Option<DirectHost>, Box<dyn Error>> {
        let Some(bind) = self.direct_bind else {
            return Ok(None);
        };
        let Some(directory) = self.direct_invitation_dir.as_deref() else {
            return Ok(Some(DirectHost {
                bind,
                initial: None,
            }));
        };
        let directory = output_directory(directory)?;
        Ok(Some(DirectHost {
            bind,
            initial: Some(InitialInvitation {
                directory,
                advertised: self.direct_advertise,
            }),
        }))
    }
}

fn output_directory(directory: &Path) -> Result<File, Box<dyn Error>> {
    if directory.canonicalize()? != directory {
        return Err("Direct invitation directory must be an absolute canonical path".into());
    }
    let directory =
        open_archive_directory(directory).map_err(|error| -> Box<dyn Error> { error })?;
    match statat(&directory, EXPORT, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => Ok(directory),
        Ok(_) => Err("Direct invitation.txt already exists".into()),
        Err(error) => Err(error.into()),
    }
}

impl DirectHost {
    pub(crate) fn address(&self) -> SocketAddr {
        self.bind
    }

    pub(crate) async fn configure(
        &self,
        runtime: &mut cate_engine::LocalRuntime,
    ) -> Result<cate_engine::DirectRuntimeAccess, Box<dyn Error>> {
        Ok(runtime.configure_manual_direct(self.bind).await?)
    }

    pub(crate) fn publish(&self, access: &cate_engine::DirectRuntimeAccess) -> io::Result<()> {
        if let Some(initial) = &self.initial {
            let invitation = access.invite_portable(initial.advertised)?;
            write_invitation(&initial.directory, &invitation)?;
        }
        Ok(())
    }
}

fn write_invitation(directory: &File, invitation: &DirectInvitation) -> io::Result<()> {
    let code = invitation.to_code().map_err(io::Error::other)?;
    let mut nonce = [0; 16];
    fill_random(&mut nonce)?;
    let scratch = format!(".direct-invitation-{:032x}", u128::from_be_bytes(nonce));
    let private = Mode::RUSR | Mode::WUSR;
    let mut file = File::from(openat(
        directory,
        scratch.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        private,
    )?);
    let result = (|| -> io::Result<()> {
        fchmod(&file, private)?;
        file.write_all(code.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        linkat(
            directory,
            scratch.as_str(),
            directory,
            EXPORT,
            AtFlags::empty(),
        )?;
        Ok(())
    })();
    let cleanup = unlinkat(directory, scratch.as_str(), AtFlags::empty());
    result?;
    cleanup?;
    directory.sync_all()
}
