use cate_foundation::fill_random;
use cate_model::EpochId;
use std::io;

/// Composition supplies this port; tests may inject deterministic epochs.
pub trait EpochSource {
    fn fresh_epoch(&self) -> io::Result<EpochId>;
}

/// Native default: a fresh 128-bit OS-random identifier, independent of product
/// version, workspace root, wall clock and process ID. This is not a network key.
pub struct OsEpochSource;
impl EpochSource for OsEpochSource {
    fn fresh_epoch(&self) -> io::Result<EpochId> {
        let mut bytes = [0; 16];
        fill_random(&mut bytes)?;
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(EpochId::new(hex).expect("32 lowercase hex bytes satisfy the ID grammar"))
    }
}
