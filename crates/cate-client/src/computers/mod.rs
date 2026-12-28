//! The computers a device knows and the workspaces on them (Electron
//! `client/machines`). A computer says which workspaces it has; this device
//! keeps how to reach it, the last list to show while it is offline and how its
//! own sidebar is arranged. Nothing here dials: a shell follows each computer
//! and reports what it says.
mod list;
mod pairing;
mod placement;
mod redial;
mod target;
mod warnings;

pub use list::{
    Computers, ComputersFile, ListedComputer, ListedWorkspace, StoredComputer, StoredWorkspace,
    UpdateState,
};
pub use pairing::{NOT_A_PAIRING_CODE, pairing_invitation};
pub use placement::{
    ComputerState, RECONNECT_GRACE, placement_changes_at, reachable, reconnecting,
};
pub use redial::{Redial, lost};
pub use target::{
    ComputerKind, ComputerTarget, THIS_COMPUTER, computer_of, id_on_computer, paired_key,
    paired_scope, workspace_id_on,
};
pub use warnings::{
    LeaveVerb, Overlap, StoppingWorkspace, forget_warning, overlap_words, remove_warning,
    stop_warning, stopping_warning, work_summary,
};
