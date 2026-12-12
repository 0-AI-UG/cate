use cate_foundation::JsonStore;
use cate_transport::DirectIdentity;
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

use super::DeviceKey;

const MAX_APPROVED_DEVICES: usize = 128;
const MAX_BYTES: usize = 128 * 1024;
const FILE: &str = "direct-devices.json";

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u32,
    workspace: String,
    runtime_key: Vec<u8>,
    approved: Vec<Vec<u8>>,
}

impl Stored {
    fn valid(&self) -> bool {
        self.version == 1
            && self.workspace.len() == 32
            && self.workspace.bytes().all(|byte| byte.is_ascii_hexdigit())
            && DirectIdentity::valid_public_key(&self.runtime_key)
            && self.approved.len() <= MAX_APPROVED_DEVICES
            && self
                .approved
                .iter()
                .all(|key| DirectIdentity::valid_public_key(key))
            && self.approved.windows(2).all(|keys| keys[0] < keys[1])
    }
}

/// Whether the workspace ever granted a device network access.
pub(super) fn saved(directory: &Path) -> io::Result<bool> {
    directory.join(FILE).try_exists()
}

pub(super) struct ApprovalRegistry {
    store: JsonStore<Stored>,
    record: Option<Stored>,
    initial: Stored,
}

impl ApprovalRegistry {
    pub(super) fn open(
        directory: &Path,
        workspace: &str,
        runtime_key: DeviceKey,
    ) -> io::Result<Self> {
        let mut store = JsonStore::new(&directory.join(FILE), MAX_BYTES, Stored::valid)
            .map_err(io::Error::other)?;
        let record = store.load_strict().map_err(io::Error::other)?;
        if record.as_ref().is_some_and(|record| {
            record.workspace != workspace || record.runtime_key != runtime_key
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "direct device grants belong to another workspace or runtime key",
            ));
        }
        Ok(Self {
            store,
            record,
            initial: Stored {
                version: 1,
                workspace: workspace.into(),
                runtime_key: runtime_key.to_vec(),
                approved: Vec::new(),
            },
        })
    }

    pub(super) fn keys(&self) -> Vec<DeviceKey> {
        self.record
            .as_ref()
            .unwrap_or(&self.initial)
            .approved
            .iter()
            .map(|key| key.as_slice().try_into().expect("validated Ed25519 pin"))
            .collect()
    }

    pub(super) fn change(&mut self, key: &DeviceKey, approve: bool) -> io::Result<bool> {
        if self.store.read_only().map_err(io::Error::other)? != self.record {
            return Err(io::Error::other(
                "direct device grants changed outside the runtime",
            ));
        }
        let mut next = self.record.as_ref().unwrap_or(&self.initial).clone();
        match (
            next.approved
                .binary_search_by(|known| known.as_slice().cmp(key)),
            approve,
        ) {
            (Ok(index), false) => {
                next.approved.remove(index);
            }
            (Err(index), true) => {
                if next.approved.len() >= MAX_APPROVED_DEVICES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "too many approved direct devices",
                    ));
                }
                next.approved.insert(index, key.to_vec());
            }
            _ => return Ok(false),
        }
        self.store.save(&next).map_err(io::Error::other)?;
        self.record = Some(next);
        Ok(true)
    }
}
