use std::{
    collections::VecDeque,
    io::{self, Read},
    mem,
};
use tokio::task::{JoinHandle, spawn_blocking};

pub const MAX_PULL_BYTES: usize = 64 * 1024;

type Source = Box<dyn Read + Send>;
type ReadJob = JoinHandle<io::Result<(Source, Vec<u8>)>>;

/// An exact-length body with one blocking read started per granted credit.
/// Cancelling a pull leaves its outstanding read available to the next pull.
/// Dropping the body aborts queued work. A running blocking read may finish
/// its current chunk, and no further chunk will be requested.
pub struct PullBody {
    source: Option<Source>,
    remaining: u64,
    in_flight: Option<ReadJob>,
    buffered: VecDeque<u8>,
    failure: Option<io::ErrorKind>,
}

impl PullBody {
    pub fn new<R: Read + Send + 'static>(source: R, length: u64) -> Self {
        Self {
            source: Some(Box::new(source)),
            remaining: length,
            in_flight: None,
            buffered: VecDeque::new(),
            failure: None,
        }
    }

    pub(crate) fn unread_bytes(&self) -> u64 {
        self.remaining + self.buffered.len() as u64
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.unread_bytes() == 0 && self.failure.is_none()
    }

    pub async fn pull(&mut self, credit: usize) -> io::Result<Option<Vec<u8>>> {
        if !(1..=MAX_PULL_BYTES).contains(&credit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "body credit must be between 1 and 64 KiB",
            ));
        }
        if let Some(kind) = self.failure {
            return Err(kind.into());
        }
        if self.buffered.is_empty() {
            if self.remaining == 0 {
                return Ok(None);
            }
            if self.in_flight.is_none() {
                let mut source = self.source.take().expect("unread body source");
                let size = self.remaining.min(credit as u64) as usize;
                self.in_flight = Some(spawn_blocking(move || {
                    let mut bytes = vec![0; size];
                    source.read_exact(&mut bytes)?;
                    Ok((source, bytes))
                }));
            }
            // Await the handle by reference so cancelling the waiter does not
            // relinquish or reschedule its read.
            let joined = self.in_flight.as_mut().expect("body read job").await;
            self.in_flight = None;
            match joined.map_err(io::Error::other).and_then(|result| result) {
                Ok((source, bytes)) => {
                    self.remaining -= bytes.len() as u64;
                    if self.remaining != 0 {
                        self.source = Some(source);
                    }
                    self.buffered = bytes.into();
                }
                Err(error) => {
                    self.failure = Some(error.kind());
                    return Err(error);
                }
            }
        }
        if self.buffered.len() > credit {
            return Ok(Some(self.buffered.drain(..credit).collect()));
        }
        Ok(Some(mem::take(&mut self.buffered).into()))
    }
}

impl Drop for PullBody {
    fn drop(&mut self) {
        if let Some(job) = &self.in_flight {
            job.abort();
        }
    }
}
