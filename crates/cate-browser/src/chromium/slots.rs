//! The slots of the desktop and the one picture it may hold at a time.
use cate_protocol::browser_host::MAX_RETAINED_PAGE_SLOTS;
use std::{collections::BTreeMap, num::NonZeroU64};

/// A control connection grants one producer surface at a time.
#[derive(Default)]
pub(super) struct FrameLease {
    last_sequence: u64,
    outstanding: bool,
}

impl FrameLease {
    pub(super) fn outstanding(&self) -> bool {
        self.outstanding
    }

    pub(super) fn next_sequence(&self) -> Option<NonZeroU64> {
        if self.outstanding {
            return None;
        }
        self.last_sequence.checked_add(1).and_then(NonZeroU64::new)
    }

    pub(super) fn publish(&mut self, sequence: NonZeroU64) -> bool {
        if self.next_sequence() != Some(sequence) {
            return false;
        }
        self.last_sequence = sequence.get();
        self.outstanding = true;
        true
    }

    pub(super) fn release(&mut self, sequence: u64) -> bool {
        if !self.outstanding || self.last_sequence != sequence {
            return false;
        }
        self.outstanding = false;
        true
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SlotError {
    Busy,
    Full,
    Stale,
    IdExhausted,
}

pub(super) struct PageSlots<T> {
    pages: BTreeMap<NonZeroU64, T>,
    selected: Selection,
    last_id: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Implicit,
    Retained(NonZeroU64),
    Retired,
}

impl<T> Default for PageSlots<T> {
    fn default() -> Self {
        Self {
            pages: BTreeMap::new(),
            selected: Selection::Implicit,
            last_id: 0,
        }
    }
}

impl<T> PageSlots<T> {
    pub(super) fn open(
        &mut self,
        lease: &FrameLease,
        allocate: impl FnOnce(NonZeroU64) -> T,
    ) -> Result<NonZeroU64, SlotError> {
        if lease.outstanding() {
            return Err(SlotError::Busy);
        }
        if self.pages.len() == MAX_RETAINED_PAGE_SLOTS {
            return Err(SlotError::Full);
        }
        let id = self
            .last_id
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(SlotError::IdExhausted)?;
        self.pages.insert(id, allocate(id));
        self.last_id = id.get();
        Ok(id)
    }

    pub(super) fn get(&self, id: NonZeroU64) -> Option<&T> {
        self.pages.get(&id)
    }

    pub(super) fn select(&mut self, lease: &FrameLease, id: NonZeroU64) -> Result<(), SlotError> {
        if lease.outstanding() {
            return Err(SlotError::Busy);
        }
        if !self.pages.contains_key(&id) {
            return Err(SlotError::Stale);
        }
        self.selected = Selection::Retained(id);
        Ok(())
    }

    pub(super) fn retire(&mut self, lease: &FrameLease, id: NonZeroU64) -> Result<T, SlotError> {
        if lease.outstanding() {
            return Err(SlotError::Busy);
        }
        let page = self.pages.remove(&id).ok_or(SlotError::Stale)?;
        if self.selected == Selection::Retained(id) {
            self.selected = Selection::Retired;
        }
        Ok(page)
    }

    pub(super) fn select_implicit(&mut self, lease: &FrameLease) -> Result<(), SlotError> {
        if lease.outstanding() {
            return Err(SlotError::Busy);
        }
        self.selected = Selection::Implicit;
        Ok(())
    }

    /// The selected slot, where zero is the implicit one.
    pub(super) fn selected_id(&self) -> Option<u64> {
        match self.selected {
            Selection::Implicit => Some(0),
            Selection::Retained(id) => Some(id.get()),
            Selection::Retired => None,
        }
    }

    pub(super) fn selected<'a>(&'a self, implicit: &'a T) -> Option<&'a T> {
        match self.selected {
            Selection::Implicit => Some(implicit),
            Selection::Retained(id) => self.pages.get(&id),
            Selection::Retired => None,
        }
    }

    pub(super) fn selected_mut<'a>(&'a mut self, implicit: &'a mut T) -> Option<&'a mut T> {
        match self.selected {
            Selection::Implicit => Some(implicit),
            Selection::Retained(id) => self.pages.get_mut(&id),
            Selection::Retired => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_retains_each_page_and_retiring_never_reuses_an_id() {
        let lease = FrameLease::default();
        let mut slots = PageSlots::default();
        let mut implicit = 0;
        let first = slots.open(&lease, |_| 10).unwrap();
        let second = slots.open(&lease, |_| 20).unwrap();
        assert_eq!(slots.selected(&implicit), Some(&0));

        slots.select(&lease, first).unwrap();
        *slots.selected_mut(&mut implicit).unwrap() = 15;
        slots.select(&lease, second).unwrap();
        assert_eq!(slots.selected_mut(&mut implicit), Some(&mut 20));
        slots.select(&lease, first).unwrap();
        assert_eq!(slots.selected_mut(&mut implicit), Some(&mut 15));

        assert_eq!(slots.retire(&lease, first), Ok(15));
        assert!(slots.selected_mut(&mut implicit).is_none());
        assert_eq!(slots.select(&lease, first), Err(SlotError::Stale));
        assert_eq!(slots.retire(&lease, first), Err(SlotError::Stale));
        let third = slots.open(&lease, |_| 30).unwrap();
        assert!(third > second);
        slots.select(&lease, second).unwrap();
        assert_eq!(slots.selected_mut(&mut implicit), Some(&mut 20));
    }

    #[test]
    fn exact_frame_release_unblocks_slot_operations() {
        let mut lease = FrameLease::default();
        let mut slots = PageSlots::default();
        let mut implicit = 0;
        let first = slots.open(&lease, |_| 10).unwrap();
        let second = slots.open(&lease, |_| 20).unwrap();
        slots.select(&lease, first).unwrap();
        let sequence = lease.next_sequence().unwrap();
        assert!(lease.publish(sequence));
        assert!(lease.next_sequence().is_none());
        assert_eq!(lease.last_sequence, sequence.get());
        assert!(!lease.release(sequence.get() + 1));
        assert_eq!(slots.select(&lease, second), Err(SlotError::Busy));
        assert_eq!(slots.retire(&lease, first), Err(SlotError::Busy));
        assert_eq!(slots.open(&lease, |_| panic!()), Err(SlotError::Busy));
        assert_eq!(slots.selected_mut(&mut implicit), Some(&mut 10));

        assert!(lease.release(sequence.get()));
        assert!(!lease.release(sequence.get()));
        slots.select(&lease, second).unwrap();
        let next = lease.next_sequence().unwrap();
        assert!(!lease.publish(sequence));
        assert!(lease.publish(next));
        assert!(!lease.release(sequence.get()));
        assert!(lease.release(next.get()));
        assert_eq!(slots.open(&lease, |_| 30).unwrap().get(), second.get() + 1);
    }

    #[test]
    fn a_full_table_and_id_exhaustion_do_not_allocate() {
        let lease = FrameLease::default();
        let mut slots = PageSlots::default();
        for value in 0..MAX_RETAINED_PAGE_SLOTS {
            slots.open(&lease, |_| value).unwrap();
        }
        assert_eq!(slots.open(&lease, |_| panic!()), Err(SlotError::Full));
        let first = NonZeroU64::MIN;
        slots.retire(&lease, first).unwrap();
        assert_eq!(
            slots
                .open(&lease, |_| MAX_RETAINED_PAGE_SLOTS)
                .unwrap()
                .get(),
            MAX_RETAINED_PAGE_SLOTS as u64 + 1,
        );

        let mut exhausted = PageSlots::<()> {
            last_id: u64::MAX,
            ..PageSlots::default()
        };
        assert_eq!(
            exhausted.open(&lease, |_| panic!()),
            Err(SlotError::IdExhausted)
        );
    }
}
