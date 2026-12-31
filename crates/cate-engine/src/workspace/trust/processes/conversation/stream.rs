use super::{
    Code, ConfinedAppendWindow, ConfinedDirectory, ReadPlan, RpcError, error, prior_record,
    transcript_window, window_bounds,
};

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
    pub(super) line: &'a [u8],
    pub(super) skipped_bytes: bool,
    /// Where the record starts in the file.
    pub(super) offset: u64,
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
        let (start, line) = prior_record(&window.bytes, self.first, self.end);
        self.end = start;
        let offset = self.before + (start - self.first) as u64;
        Ok(Some(Record {
            line,
            skipped_bytes,
            offset,
        }))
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
