use super::{TrustError, TrustHandle};
use cate_foundation::{JsonStore, StoreError};
use cate_model::EpochId;
use cate_protocol::terminal_rpc::{
    ScrollbackChange, ScrollbackSnapshot, valid_workspace_scrollback,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    format: u32,
    /// Catalog `terminalScrollback`; absent follows the default.
    #[serde(
        rename = "terminalScrollback",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    lines: Option<u16>,
}

pub(super) struct Preference {
    store: JsonStore<Stored>,
    stored: Option<Stored>,
    revision: u64,
    last: Option<ScrollbackChange>,
}

impl Preference {
    pub(super) fn load(path: &Path) -> Result<Self, StoreError> {
        let mut store = JsonStore::new(path, 4096, |stored: &Stored| {
            stored.format == 1 && valid_workspace_scrollback(stored.lines)
        })?;
        let stored = store.load_strict()?;
        Ok(Self {
            store,
            stored,
            revision: 0,
            last: None,
        })
    }

    pub(super) fn lines(&self) -> Option<u16> {
        self.stored.as_ref().and_then(|stored| stored.lines)
    }

    fn verify(&self) -> Result<(), TrustError> {
        let observed = self.store.read_only().map_err(|_| TrustError::Storage)?;
        if observed != self.stored {
            return Err(TrustError::Conflict);
        }
        Ok(())
    }

    fn snapshot(&self, epoch: EpochId) -> ScrollbackSnapshot {
        ScrollbackSnapshot {
            epoch,
            revision: self.revision,
            lines: self.lines(),
        }
    }

    fn set(
        &mut self,
        epoch: EpochId,
        change: ScrollbackChange,
    ) -> Result<(ScrollbackSnapshot, bool), TrustError> {
        self.verify()?;
        if self.last.as_ref() == Some(&change) {
            return Ok((self.snapshot(epoch), false));
        }
        if change.epoch != epoch || change.expected_revision != self.revision {
            return Err(TrustError::Conflict);
        }
        if change.lines == self.lines() {
            return Ok((self.snapshot(epoch), false));
        }
        let revision = self.revision.checked_add(1).ok_or(TrustError::Exhausted)?;
        let stored = Stored {
            format: 1,
            lines: change.lines,
        };
        self.store.save(&stored).map_err(|error| match error {
            StoreError::Conflict => TrustError::Conflict,
            _ => TrustError::Storage,
        })?;
        self.revision = revision;
        self.stored = Some(stored);
        self.last = Some(change);
        Ok((self.snapshot(epoch), true))
    }
}

impl TrustHandle {
    pub(crate) async fn terminal_scrollback(&self) -> Result<ScrollbackSnapshot, TrustError> {
        self.process_work(|inner, state| {
            state.terminal_history.verify()?;
            Ok(state
                .terminal_history
                .snapshot(inner._endpoint.epoch().clone()))
        })
        .await?
    }

    pub(crate) async fn set_terminal_scrollback(
        &self,
        change: ScrollbackChange,
    ) -> Result<ScrollbackSnapshot, TrustError> {
        self.process_work(move |inner, state| {
            let (snapshot, changed) = state
                .terminal_history
                .set(inner._endpoint.epoch().clone(), change)?;
            if changed {
                state.processes.apply_workspace_scrollback(snapshot.lines);
            }
            Ok(snapshot)
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;

    #[test]
    fn workspace_scrollback_is_stored_under_its_catalog_key() {
        let fixture = TestRun::new_in(Path::new("/tmp")).unwrap();
        let path = fixture.root().join("terminal-history.json");
        let mut preference = Preference::load(&path).unwrap();
        let epoch = EpochId::new("epoch-a").unwrap();
        preference
            .set(
                epoch.clone(),
                ScrollbackChange {
                    epoch: epoch.clone(),
                    expected_revision: 0,
                    lines: Some(5000),
                },
            )
            .unwrap();
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            stored,
            serde_json::json!({"format": 1, "terminalScrollback": 5000})
        );
        assert_eq!(Preference::load(&path).unwrap().lines(), Some(5000));
        preference
            .set(
                epoch.clone(),
                ScrollbackChange {
                    epoch,
                    expected_revision: 1,
                    lines: None,
                },
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim(),
            r#"{
  "format": 1
}"#
        );
        std::fs::write(&path, br#"{"format":1,"lines":5000}"#).unwrap();
        assert!(Preference::load(&path).is_err());
    }
}
