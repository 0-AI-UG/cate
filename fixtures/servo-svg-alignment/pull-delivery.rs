use std::{future::Future, io};

use net_traits::PullBodyCommand;
use servo_base::generic_channel::{GenericCallback, SendError};
use tokio::sync::watch;

use crate::pull_body::{MAX_PULL_BYTES, PullBody};

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Outstanding,
    Cancelled,
    Finished,
}

fn latch_cancel(state: &mut State) -> bool {
    match *state {
        State::Cancelled | State::Finished => false,
        State::Idle | State::Outstanding => {
            *state = State::Cancelled;
            true
        }
    }
}

struct CallbackState(watch::Sender<State>);

impl CallbackState {
    fn command(&self, command: Result<PullBodyCommand, SendError>) {
        self.0.send_if_modified(|state| {
            if *state == State::Idle && matches!(command, Ok(PullBodyCommand::Pull)) {
                *state = State::Outstanding;
                true
            } else {
                latch_cancel(state)
            }
        });
    }
}

impl Drop for CallbackState {
    fn drop(&mut self) {
        self.0.send_if_modified(latch_cancel);
    }
}

pub(crate) struct PullDelivery {
    state: watch::Sender<State>,
    inbox: watch::Receiver<State>,
}

pub(crate) fn channel() -> Result<(GenericCallback<PullBodyCommand>, PullDelivery), SendError> {
    let (state, inbox) = watch::channel(State::Idle);
    let callback_state = CallbackState(state.clone());
    let callback = GenericCallback::new(move |command| callback_state.command(command))?;
    Ok((callback, PullDelivery { state, inbox }))
}

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "pull body delivery cancelled")
}

impl PullDelivery {
    pub(crate) async fn run(
        mut self,
        mut body: PullBody,
        cancel: impl Future<Output = ()>,
        mut publish: impl FnMut(Vec<u8>),
    ) -> io::Result<()> {
        tokio::pin!(cancel);
        loop {
            let empty = body.is_complete();
            let state = tokio::select! {
                biased;
                _ = &mut cancel => return Err(interrupted()),
                current = self.inbox.wait_for(|state| *state != State::Idle || empty) => {
                    *current.map_err(|_| interrupted())?
                },
            };
            if state == State::Cancelled {
                return Err(interrupted());
            }
            let chunk = if empty {
                None
            } else {
                tokio::select! {
                    biased;
                    _ = &mut cancel => return Err(interrupted()),
                    _ = self.inbox.wait_for(|state| *state == State::Cancelled) => {
                        return Err(interrupted());
                    },
                    chunk = body.pull(MAX_PULL_BYTES) => chunk?,
                }
            };
            let complete = body.is_complete();
            // Commit the delivery against racing cancellation. Publish after
            // releasing the watch lock so the consumer can grant new credit.
            if !self.state.send_if_modified(|state| {
                if *state == State::Cancelled {
                    return false;
                }
                *state = if complete {
                    State::Finished
                } else {
                    State::Idle
                };
                true
            }) {
                return Err(interrupted());
            }
            if let Some(chunk) = chunk {
                publish(chunk);
            }
            if complete {
                return Ok(());
            }
        }
    }
}

impl Drop for PullDelivery {
    fn drop(&mut self) {
        self.state.send_if_modified(latch_cancel);
    }
}
