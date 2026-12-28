use super::merge::{merge_text, text_splice};

/// A view's copy of a shared buffer: what it shows, and what the runtime is
/// known to have. What was typed and is not there yet survives whatever
/// happens to the connection.
#[derive(Debug, Clone)]
pub struct TextMirror {
    synced: String,
    local: String,
    /// The text the one edit on its way makes of `synced`.
    sent: Option<String>,
}

/// Inserted text at least this long is found again in the runtime's text
/// although others changed it too. A shorter match says nothing.
const TELLING: usize = 8;

impl TextMirror {
    pub fn new(text: String) -> Self {
        Self {
            synced: text.clone(),
            local: text,
            sent: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.local
    }

    /// True while something typed here may not be in the runtime.
    pub fn unsent(&self) -> bool {
        self.sent.is_some() || self.local != self.synced
    }

    /// Replaces `length` UTF-16 units at `from`, as a text view counts them.
    pub fn edit_utf16(&mut self, from: usize, length: usize, insert: &str) {
        let start = byte_at(&self.local, from);
        let end = byte_at(&self.local, from.saturating_add(length));
        self.local.replace_range(start..end, insert);
    }

    /// The next splice the runtime does not have, as bytes of the text it
    /// has: start, deleted and inserted, at most `max` bytes of the latter.
    /// None while one is on its way.
    pub fn next_edit(&mut self, max: usize) -> Option<(usize, usize, String)> {
        if self.sent.is_some() || self.local == self.synced {
            return None;
        }
        let (start, delete, insert) = text_splice(&self.synced, &self.local);
        let mut end = insert.len().min(max);
        while !insert.is_char_boundary(end) {
            end -= 1;
        }
        let insert = insert[..end].to_owned();
        let mut sent = self.synced.clone();
        sent.replace_range(start..start + delete, &insert);
        self.sent = Some(sent);
        Some((start, delete, insert))
    }

    /// The runtime took the edit on its way.
    pub fn answered(&mut self) {
        if let Some(sent) = self.sent.take() {
            self.synced = sent;
        }
    }

    /// The runtime refused the edit on its way.
    pub fn refused(&mut self) {
        self.sent = None;
    }

    /// Takes the runtime's text. What it does not have yet stays on top, also
    /// after an edit whose answer was lost.
    pub fn take(&mut self, theirs: &str) {
        let base = match self.sent.take() {
            Some(sent) if arrived(&self.synced, &sent, theirs) => sent,
            _ => std::mem::take(&mut self.synced),
        };
        self.local = rebase(&base, &self.local, theirs);
        self.synced = theirs.to_owned();
    }
}

/// Whether `theirs` already holds what turned `base` into `sent`.
fn arrived(base: &str, sent: &str, theirs: &str) -> bool {
    if theirs == sent {
        return true;
    }
    if theirs == base {
        return false;
    }
    if merge_text(base, sent, theirs, usize::MAX).is_ok_and(|merged| merged == theirs) {
        return true;
    }
    let inserted = text_splice(base, sent).2;
    inserted.len() >= TELLING && text_splice(base, theirs).2.contains(inserted)
}

/// `mine` and `theirs`, both changes of `base`, in one text. Where they cross,
/// both insertions stay.
fn rebase(base: &str, mine: &str, theirs: &str) -> String {
    if mine == base || mine == theirs {
        return theirs.to_owned();
    }
    if theirs == base {
        return mine.to_owned();
    }
    if let Ok(merged) = merge_text(base, mine, theirs, usize::MAX) {
        return merged;
    }
    let (my_start, my_delete, my_insert) = text_splice(base, mine);
    let (their_start, their_delete, their_insert) = text_splice(base, theirs);
    let (my_end, their_end) = (my_start + my_delete, their_start + their_delete);
    let mut result = String::new();
    if my_end <= their_start {
        result.push_str(&base[..my_start]);
        result.push_str(my_insert);
        result.push_str(&base[my_end..their_start]);
        result.push_str(their_insert);
        result.push_str(&base[their_end..]);
    } else if their_end <= my_start {
        result.push_str(&base[..their_start]);
        result.push_str(their_insert);
        result.push_str(&base[their_end..my_start]);
        result.push_str(my_insert);
        result.push_str(&base[my_end..]);
    } else {
        result.push_str(&base[..my_start.min(their_start)]);
        result.push_str(their_insert);
        result.push_str(my_insert);
        result.push_str(&base[my_end.max(their_end)..]);
    }
    result
}

/// The byte where the UTF-16 unit `units` starts; the end past the text.
fn byte_at(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (at, character) in text.char_indices() {
        if seen >= units {
            return at;
        }
        seen += character.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_whose_answer_was_lost_is_neither_doubled_nor_dropped() {
        let typed = || {
            let mut mirror = TextMirror::new("one\n".into());
            mirror.edit_utf16(4, 0, "two\n");
            mirror.next_edit(usize::MAX).unwrap();
            mirror
        };
        // It arrived, alone or before another's change.
        for theirs in ["one\ntwo\n", "zero\none\ntwo\n"] {
            let mut mirror = typed();
            mirror.take(theirs);
            assert_eq!(mirror.text(), theirs);
            assert!(!mirror.unsent(), "{theirs}");
        }
        // Typed on meanwhile: what arrived is not added a second time.
        for theirs in ["one\ntwo\n", "zero\none\ntwo\n"] {
            let mut mirror = typed();
            mirror.edit_utf16(8, 0, "three\n");
            mirror.take(theirs);
            assert_eq!(mirror.text(), format!("{theirs}three\n"));
        }
        // It did not: it goes again, on what is there now.
        for (theirs, text) in [("one\n", "one\ntwo\n"), ("zero\none\n", "zero\none\ntwo\n")] {
            let mut mirror = typed();
            mirror.take(theirs);
            assert_eq!(mirror.text(), text);
            assert!(mirror.next_edit(usize::MAX).is_some());
        }
    }
}
