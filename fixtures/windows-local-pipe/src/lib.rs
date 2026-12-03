#![cfg(windows)]

use std::{
    io, mem,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions},
    sync::Mutex,
};
use windows_sys::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY};

fn local_pipe(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|path| {
            path.encode_utf16().count() <= 256
                && path.strip_prefix(r"\\.\pipe\").is_some_and(|name| {
                    !name.is_empty()
                        && !name.contains(['/', '\\'])
                        && !name.chars().any(char::is_control)
                })
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid local pipe address"))
}

pub struct LocalListener {
    address: PathBuf,
    pending: Mutex<NamedPipeServer>,
}

impl LocalListener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        let address = local_pipe(path)?;
        let first = ServerOptions::new()
            .first_pipe_instance(true)
            .create_for_current_user(address)?;
        Ok(Self {
            address: path.to_owned(),
            pending: Mutex::new(first),
        })
    }

    pub async fn accept(&self) -> io::Result<NamedPipeServer> {
        let mut pending = self.pending.lock().await;
        loop {
            match pending.connect().await {
                Ok(()) => break,
                Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA as i32) => {
                    // The client closed before accept. Reset the instance
                    // without releasing ownership of the pipe name.
                    pending.disconnect()?;
                }
                Err(error) => return Err(error),
            }
        }
        // Publish the next instance before the accepted stream can drop.
        match ServerOptions::new().create_for_current_user(&self.address) {
            Ok(next) => Ok(mem::replace(&mut *pending, next)),
            Err(error) => {
                pending.disconnect()?;
                Err(error)
            }
        }
    }
}

pub async fn connect_local(path: &Path) -> io::Result<NamedPipeClient> {
    let address = local_pipe(path)?;
    loop {
        match ClientOptions::new().open_for_current_user(address) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests;
