use super::{
    Code, ConfinedAppendWindow, ConfinedDirectory, MESSAGE_BYTES, PAGE_BYTES, ReadPlan, RpcError,
    WindowPage, error, prior_record, rpc, transcript_window, window_bounds,
};
use rpc::{ConversationMessage, ConversationRole};
use std::collections::VecDeque;

pub(super) struct ReverseRecords<'a> {
    directory: &'a ConfinedDirectory,
    plan: &'a ReadPlan,
    initial: &'a ConfinedAppendWindow,
    window: Option<ConfinedAppendWindow>,
    first: usize,
    end: usize,
    pub(super) before: u64,
    older_windows: u8,
}

pub(super) struct Record<'a> {
    pub(super) boundary: u64,
    pub(super) line: &'a [u8],
    pub(super) skipped_bytes: bool,
}

impl<'a> ReverseRecords<'a> {
    pub(super) fn new(
        directory: &'a ConfinedDirectory,
        plan: &'a ReadPlan,
        initial: &'a ConfinedAppendWindow,
    ) -> Self {
        let (first, end, before) = window_bounds(initial);
        Self {
            directory,
            plan,
            initial,
            window: None,
            first,
            end,
            before,
            older_windows: 3,
        }
    }

    pub(super) fn next(&mut self) -> Result<Option<Record<'_>>, RpcError> {
        let mut skipped_bytes = false;
        while self.end <= self.first {
            if self.before == 0 || self.older_windows == 0 {
                return Ok(None);
            }
            let window = transcript_window(self.directory, self.plan, Some(self.before))?;
            if window.stamp.identity != self.initial.stamp.identity {
                return Err(error(Code::Conflict, "conversation file was replaced"));
            }
            (self.first, self.end, self.before) = window_bounds(&window);
            skipped_bytes |= self.end <= self.first || !window.bytes.ends_with(b"\n");
            self.window = Some(window);
            self.older_windows -= 1;
        }
        let window = self.window.as_ref().unwrap_or(self.initial);
        let boundary = window.offset + self.end as u64;
        let (start, line) = prior_record(&window.bytes, self.first, self.end);
        self.end = start;
        Ok(Some(Record {
            boundary,
            line,
            skipped_bytes,
        }))
    }
}

pub(super) struct Group {
    pub(super) role: ConversationRole,
    before: u64,
    segments: VecDeque<String>,
    bytes: usize,
    timestamp: Option<String>,
    truncated: bool,
}

impl Group {
    pub(super) fn new(role: ConversationRole, before: u64) -> Self {
        Self {
            role,
            before,
            segments: VecDeque::new(),
            bytes: 0,
            timestamp: None,
            truncated: false,
        }
    }

    pub(super) fn prepend(&mut self, text: &str, separator: &str, timestamp: Option<String>) {
        self.timestamp = timestamp;
        let bound = text.floor_char_boundary(MESSAGE_BYTES);
        if bound < text.len() {
            self.segments.clear();
            self.bytes = 0;
            self.truncated = true;
        } else if !separator.is_empty() && !self.segments.is_empty() {
            self.segments.push_front(separator.into());
            self.bytes += separator.len();
        }
        self.truncated |= self.bytes + bound > MESSAGE_BYTES;
        self.segments.push_front(text[..bound].into());
        self.bytes += bound;
        while self.bytes > MESSAGE_BYTES {
            let last = self.segments.back_mut().expect("nonempty group");
            let remove = self.bytes - MESSAGE_BYTES;
            if last.len() <= remove {
                self.bytes -= last.len();
                self.segments.pop_back();
            } else {
                let keep = last.floor_char_boundary(last.len() - remove);
                self.bytes -= last.len() - keep;
                last.truncate(keep);
            }
        }
    }

    fn finish(self, partial: bool) -> ConversationMessage {
        ConversationMessage {
            role: self.role,
            text: self.segments.into_iter().collect(),
            timestamp: self.timestamp,
            truncated: self.truncated || partial,
        }
    }
}

#[derive(Default)]
pub(super) struct RecentPage {
    pub(super) messages: Vec<ConversationMessage>,
    text_bytes: usize,
    pub(super) before: Option<u64>,
}
impl RecentPage {
    pub(super) fn push(&mut self, group: Group, partial: bool) -> bool {
        let before = group.before;
        let mut message = group.finish(partial);
        message.text = message.text.trim().to_owned();
        self.push_message(before, message)
    }

    pub(super) fn push_verbatim(&mut self, group: Group, partial: bool) -> bool {
        self.push_message(group.before, group.finish(partial))
    }

    fn push_message(&mut self, before: u64, message: ConversationMessage) -> bool {
        if message.text.trim().is_empty() {
            return true;
        }
        if self.messages.len() == rpc::MAX_CONVERSATION_MESSAGES
            || self.text_bytes + message.text.len() > PAGE_BYTES
        {
            self.before = Some(before);
            return false;
        }
        self.text_bytes += message.text.len();
        self.messages.push(message);
        true
    }

    pub(super) fn finish(mut self, fallback: u64) -> WindowPage {
        self.messages.reverse();
        let before = self.before.unwrap_or(fallback);
        (self.messages, (before > 0).then_some((before, None)))
    }
}

pub(super) fn utc_millis(millis: f64) -> Option<String> {
    if !(0.0..=253_402_300_799_999.0).contains(&millis) {
        return None;
    }
    let millis = millis as u64;
    let seconds = millis / 1_000;
    // Convert Unix days to a proleptic Gregorian civil date.
    let day = seconds / 86_400 + 719_468;
    let era = day / 146_097;
    let day_of_era = day % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    let date = day_of_year - (153 * march_month + 2) / 5 + 1;
    let year = era * 400 + year_of_era + u64::from(month <= 2);
    let hour = seconds / 3_600 % 24;
    let minute = seconds / 60 % 60;
    let second = seconds % 60;
    let fraction = millis % 1_000;
    Some(format!(
        "{year:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}.{fraction:03}Z"
    ))
}
