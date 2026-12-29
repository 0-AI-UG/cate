//! The files an agent chat previews (images, Markdown, HTML), by the ids its
//! messages and steps carry. A CLI's store has what was pasted into it. Files
//! sent with a prompt are matched here to the message the prompt became, the
//! same for every CLI, and a reply names files in its Markdown.
//!
//! Only an id a conversation showed is read: a path only inside the agent's
//! checkout or the workspace, following no links, a stored image only from
//! the agent's own session.

use super::{Code, ReadPlan, RpcError, Value, error, opencode, read_with_archive_retry, rpc};
use base64::Engine as _;
use cate_foundation::ConfinedDirectory;
use cate_model::{AgentProvider, preview_type_of, valid_file_id};
use cate_protocol::file_rpc::{MAX_AGENT_IMAGE_BYTES, MAX_AGENT_TEXT_BYTES};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// Ids one agent's conversation showed, the latest kept.
const MAX_SHOWN: usize = 2048;
/// Prompts with files remembered per agent.
const MAX_SENT: usize = 100;
/// How coarsely a CLI's store may date a prompt.
const STORE_PRECISION_SECONDS: i64 = 60;
/// The longest record that can hold a stored image, and the most of a
/// session file searched for one.
const MAX_RECORD_BYTES: usize = 32 * 1024 * 1024;
const MAX_SEARCH_BYTES: u64 = 512 * 1024 * 1024;

/// A prompt that went out with files a chat previews.
struct Sent {
    text: String,
    files: Vec<String>,
    at: jiff::Timestamp,
}

pub(in crate::workspace::trust::processes) type SharedFiles = Arc<Mutex<Files>>;

/// No step under the lock can leave a list half changed.
pub(in crate::workspace::trust::processes) fn lock(files: &SharedFiles) -> MutexGuard<'_, Files> {
    files.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What one agent's chat shows.
#[derive(Default)]
pub(in crate::workspace::trust::processes) struct Files {
    sent: VecDeque<Sent>,
    shown: VecDeque<String>,
}

impl Files {
    /// A prompt that started a turn with `files`.
    pub(in crate::workspace::trust::processes) fn sent(
        &mut self,
        text: String,
        files: Vec<String>,
    ) {
        let files: Vec<String> = files
            .into_iter()
            .filter(|file| preview_type_of(file).is_some() && valid_file_id(file))
            .collect();
        if files.is_empty() {
            return;
        }
        if self.sent.len() == MAX_SENT {
            self.sent.pop_front();
        }
        self.sent.push_back(Sent {
            text: text.trim().to_owned(),
            files,
            at: jiff::Timestamp::now(),
        });
    }

    /// Adds to `messages` the files of the prompts they were and those their
    /// replies name, and remembers every id they show. Doing it again changes
    /// nothing. `folder` is where the agent runs.
    pub(in crate::workspace::trust::processes) fn show(
        &mut self,
        messages: &mut [rpc::ConversationMessage],
        folder: &Path,
    ) {
        let mut from = 0;
        for sent in &self.sent {
            let found = messages.iter().skip(from).position(|message| {
                // Typed paths follow the text on lines of their own.
                let rest = message.text.trim().strip_prefix(sent.text.as_str());
                message.role == rpc::ConversationRole::User
                    && rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('\n'))
                    && message
                        .timestamp
                        .as_deref()
                        .and_then(|time| time.parse::<jiff::Timestamp>().ok())
                        .is_none_or(|time| {
                            time.as_second() >= sent.at.as_second() - STORE_PRECISION_SECONDS
                        })
            });
            if let Some(found) = found {
                add(&mut messages[from + found].files, &sent.files);
                from += found + 1;
            }
        }
        for message in messages.iter_mut() {
            if message.role == rpc::ConversationRole::Assistant {
                let named = linked(&message.text, folder);
                add(&mut message.files, &named);
            }
        }
        for id in messages.iter().flat_map(|message| &message.files) {
            if !self.shown.contains(id) {
                if self.shown.len() == MAX_SHOWN {
                    self.shown.pop_front();
                }
                self.shown.push_back(id.clone());
            }
        }
    }

    pub(in crate::workspace::trust::processes) fn shows(&self, id: &str) -> bool {
        self.shown.iter().any(|shown| shown == id)
    }

    /// The folder of an image the person sent with a prompt, wherever it
    /// lies: a pasted one is a temporary file of its own.
    pub(in crate::workspace::trust::processes) fn attached_folder(
        &self,
        id: &str,
    ) -> Option<PathBuf> {
        let image = preview_type_of(id).is_some_and(|kind| kind.starts_with("image/"));
        let sent = self.sent.iter().flat_map(|sent| &sent.files);
        (image && sent.clone().any(|file| file == id))
            .then(|| Path::new(id).parent()?.canonicalize().ok())
            .flatten()
    }

    /// Another conversation: nothing of the last one is shown.
    pub(in crate::workspace::trust::processes) fn reset(&mut self) {
        self.sent.clear();
        self.shown.clear();
    }
}

fn add(files: &mut Vec<String>, more: &[String]) {
    for file in more {
        if files.len() < rpc::MAX_CONVERSATION_MESSAGE_FILES && !files.contains(file) {
            files.push(file.clone());
        }
    }
}

/// The files a reply's Markdown shows or links that a chat previews, relative
/// ones taken in `folder`.
fn linked(text: &str, folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    for (at, _) in text.match_indices("](") {
        if files.len() == rpc::MAX_CONVERSATION_MESSAGE_FILES {
            break;
        }
        let rest = &text[at + 2..];
        let rest = rest.strip_prefix('<').unwrap_or(rest);
        let end = rest
            .find(|c: char| c == ')' || c == '>' || c.is_whitespace())
            .unwrap_or(0);
        let target = &rest[..end];
        let target = match target.get(..7) {
            Some(scheme) if scheme.eq_ignore_ascii_case("file://") => &target[7..],
            _ => target,
        };
        let target = target.split('#').next().unwrap_or_default();
        // Another scheme names no file.
        let scheme = target.split_once(':').is_some_and(|(scheme, _)| {
            scheme.len() > 1
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        });
        if scheme || preview_type_of(target).is_none() {
            continue;
        }
        let file = decoded(target);
        let Some(file) = absolute(Path::new(&file), folder) else {
            continue;
        };
        if let Some(file) = file.to_str()
            && valid_file_id(file)
        {
            files.push(file.to_owned());
        }
    }
    files
}

/// `text` with its percent escapes read, or as it is when they are none.
pub(super) fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escape = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match escape {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// `file` as an absolute path with no `.` or `..` left in it.
fn absolute(file: &Path, folder: &Path) -> Option<PathBuf> {
    let joined = folder.join(file);
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out.is_absolute().then_some(out)
}

/// Where the bytes of a shown id are.
pub(crate) enum Source {
    /// A file, readable only inside one of these folders.
    Path { file: PathBuf, roots: Vec<PathBuf> },
    /// An image the session's store holds.
    Stored { plan: Box<ReadPlan>, id: String },
}

fn unavailable() -> RpcError {
    error(Code::Gone, "the file cannot be previewed")
}

impl Source {
    /// The preview's bytes: an image whole, the start of a text. Blocking.
    /// `max_pixels`: how long an image's longer side needs to be.
    pub(crate) fn read(self, max_pixels: Option<u32>) -> Result<Vec<u8>, RpcError> {
        let bytes = match self {
            Self::Path { file, roots } => read_path(&file, &roots),
            Self::Stored { plan, id } => read_stored(&plan, &id),
        }?;
        Ok(match max_pixels {
            Some(max_pixels) => super::shrink::shrink(bytes, max_pixels),
            None => bytes,
        })
    }
}

fn read_path(file: &Path, roots: &[PathBuf]) -> Result<Vec<u8>, RpcError> {
    let kind = file
        .to_str()
        .and_then(preview_type_of)
        .ok_or_else(unavailable)?;
    let (root, inside) = roots
        .iter()
        .find_map(|root| Some((root, file.strip_prefix(root).ok()?)))
        .ok_or_else(unavailable)?;
    let directory = ConfinedDirectory::open(root).map_err(|_| unavailable())?;
    if kind.starts_with("image/") {
        directory.read_unaliased(inside, MAX_AGENT_IMAGE_BYTES as usize)
    } else {
        directory.read_start(inside, MAX_AGENT_TEXT_BYTES as usize)
    }
    .map_err(|_| unavailable())
}

pub(super) fn read_stored(plan: &ReadPlan, id: &str) -> Result<Vec<u8>, RpcError> {
    let data = if plan.provider == AgentProvider::OpenCode {
        read_with_archive_retry(plan, |directory, plan, _| {
            opencode::image(directory, plan, id)
        })?
    } else {
        read_with_archive_retry(plan, |directory, plan, _| {
            let (_, file) = directory
                .open_canonical(&plan.source.relative)
                .map_err(|_| unavailable())?;
            search(
                BufReader::new(file.take(MAX_SEARCH_BYTES)),
                plan.provider,
                id,
            )
        })?
    };
    let data = data.ok_or_else(unavailable)?;
    if data.len() / 4 * 3 > MAX_AGENT_IMAGE_BYTES as usize + 3 {
        return Err(unavailable());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| unavailable())?;
    (bytes.len() <= MAX_AGENT_IMAGE_BYTES as usize)
        .then_some(bytes)
        .ok_or_else(unavailable)
}

/// The base64 of the stored image `id` in a JSONL session.
fn search(
    mut reader: impl BufRead,
    provider: AgentProvider,
    id: &str,
) -> Result<Option<String>, RpcError> {
    let (record_id, index) = id.rsplit_once('#').ok_or_else(unavailable)?;
    let index: usize = index.parse().map_err(|_| unavailable())?;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_RECORD_BYTES as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| unavailable())?;
        if read == 0 {
            return Ok(None);
        }
        // A cheap look first: most records are not the one.
        if !line
            .windows(record_id.len())
            .any(|w| w == record_id.as_bytes())
        {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let found = match provider {
            AgentProvider::ClaudeCode if record["uuid"] == record_id => {
                let source = &super::claude::user_content(&record)[index]["source"];
                (source["type"] == "base64")
                    .then(|| source["data"].as_str())
                    .flatten()
            }
            AgentProvider::Codex
                if record["type"] == "event_msg" && record["timestamp"] == record_id =>
            {
                user_images(&record["payload"])
                    .get(index)
                    .and_then(|image| data_url(image))
            }
            AgentProvider::Pi if record["id"] == record_id => {
                record["message"]["content"][index]["data"].as_str()
            }
            _ => None,
        };
        if let Some(found) = found {
            return Ok(Some(found.to_owned()));
        }
    }
}

/// The base64 of an image `data:` URL.
pub(super) fn data_url(url: &str) -> Option<&str> {
    let (kind, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    kind.starts_with("image/").then_some(data)
}

/// The images of a Codex user message, in order: the files (`local_image`)
/// and `data:` URLs (`image`) of an item's content, or a legacy message's
/// `local_images` and `images`.
pub(super) fn user_images(payload: &Value) -> Vec<&str> {
    if let Some(content) = payload["item"]["content"].as_array() {
        content
            .iter()
            .filter_map(|part| match part["type"].as_str()? {
                "local_image" => part["path"].as_str(),
                "image" => part["image_url"].as_str(),
                _ => None,
            })
            .collect()
    } else {
        ["local_images", "images"]
            .into_iter()
            .flat_map(|field| payload[field].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .filter(|image| !image.is_empty())
            .collect()
    }
}

/// The ids of a message's images: a file by its path, one the store holds by
/// `record` and its place. `images` gives each one's place and what it is.
pub(super) fn image_ids<'a>(
    record: &str,
    images: impl Iterator<Item = (usize, Image<'a>)>,
) -> Vec<String> {
    images
        .filter_map(|(index, image)| match image {
            Image::File(path) => Some(path.to_owned()),
            Image::Stored => (!record.is_empty()).then(|| format!("{record}#{index}")),
        })
        .filter(|id| valid_file_id(id))
        .take(rpc::MAX_CONVERSATION_MESSAGE_FILES)
        .collect()
}

pub(super) enum Image<'a> {
    File(&'a str),
    Stored,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn only_a_shown_file_inside_the_checkout_is_read_and_no_link_is_followed() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let base = run.root().canonicalize().unwrap();
        let checkout = base.join("checkout");
        fs::create_dir(&checkout).unwrap();
        fs::write(checkout.join("notes.md"), "n".repeat(20_000)).unwrap();
        fs::write(base.join("outside.md"), "secret").unwrap();
        symlink(base.join("outside.md"), checkout.join("link.md")).unwrap();
        symlink(&base, checkout.join("up")).unwrap();
        let read = |name: &str| {
            Source::Path {
                file: checkout.join(name),
                roots: vec![checkout.clone()],
            }
            .read(None)
        };
        assert_eq!(
            read("notes.md").unwrap().len(),
            MAX_AGENT_TEXT_BYTES as usize
        );
        // An image is read whole, so one over the limit is refused.
        for (name, length) in [("at.png", 0), ("over.png", 1)] {
            let image = fs::File::create(checkout.join(name)).unwrap();
            image
                .set_len(u64::from(MAX_AGENT_IMAGE_BYTES + length))
                .unwrap();
        }
        assert_eq!(
            read("at.png").unwrap().len(),
            MAX_AGENT_IMAGE_BYTES as usize
        );
        assert!(read("over.png").is_err());
        assert!(read("link.md").is_err());
        assert!(read("up/outside.md").is_err());
        assert!(read("../outside.md").is_err());
        assert!(
            Source::Path {
                file: base.join("outside.md"),
                roots: vec![checkout.clone()],
            }
            .read(None)
            .is_err()
        );

        // A link a reply names is shown by its own path, never by what it
        // points at; an id no conversation showed is not shown at all.
        let mut files = Files::default();
        let mut messages = [rpc::ConversationMessage {
            role: rpc::ConversationRole::Assistant,
            text: "[a](notes.md) [b](../outside.md) [c](https://host/x.md)".into(),
            timestamp: None,
            truncated: false,
            files: Vec::new(),
        }];
        files.show(&mut messages, &checkout);
        assert!(files.shows(checkout.join("notes.md").to_str().unwrap()));
        assert_eq!(messages[0].files.len(), 2);
        assert!(!files.shows("/etc/hosts"));
    }

    #[test]
    fn only_an_image_the_person_sent_is_found_wherever_it_lies() {
        let run = cate_test_support::TestRun::new_in(Path::new("/tmp")).unwrap();
        let base = run.root().canonicalize().unwrap();
        let path = |name: &str| base.join(name).to_str().unwrap().to_owned();
        let mut files = Files::default();
        files.sent("look".into(), vec![path("pasted.png"), path("notes.md")]);
        assert_eq!(
            files.attached_folder(&path("pasted.png")),
            Some(base.clone())
        );
        assert_eq!(files.attached_folder(&path("notes.md")), None);
        assert_eq!(files.attached_folder(&path("other.png")), None);
    }
}
