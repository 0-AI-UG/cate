use std::io;

/// Fill from the operating system's cryptographic entropy source. There is no
/// time/PID/account-state fallback; callers must propagate an unavailable source.
pub fn fill_random(bytes: &mut [u8]) -> io::Result<()> {
    getrandom::fill(bytes).map_err(io::Error::other)
}
