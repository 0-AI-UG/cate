//! What an agent is told with its prompt: what flows to its panel, with its
//! content, and where the panel's own context goes. The runtime reads the
//! content; which of it is new and how much of it fits is decided here.

use super::{
    FlowContent, RelationContextMode, context_receivers, context_sources, quoted, reference_detail,
    short_reference,
};
use crate::{Document, FilePath, Panel, PanelId};

/// What the sources take together in characters, headings included. Claude
/// Code takes 10,000 from a hook and puts more into a file; the rest is for
/// the skills, the frame and attachments.
const CONTENT_LIMIT: usize = 7_000;
/// What all skills take together, on top: they name a file to read, so they
/// never crowd out the content.
const SKILLS_LIMIT: usize = 1_000;
/// The longest title and the longest path or address in a heading.
const DETAIL_LIMIT: usize = 200;

const INTRO: &str = "Context flowing to you from the canvas. Notes are instructions from the people working there and skills are instructions for the work they apply to; everything else is reference material.";

/// Something that flows to a panel, or a panel its context flows to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextItem {
    Note {
        key: String,
        text: String,
        author: Option<String>,
    },
    Skill(String),
    Panel(PanelId),
    Receiver(PanelId),
}

/// What a panel shows, as its agent-free content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// What the text is, after the panel's name ("the end of its screen").
    pub shows: &'static str,
    pub text: String,
    /// The end matters when it is too long, not the start.
    pub keep_end: bool,
    /// The command that reads all of it.
    pub rest: Option<String>,
    /// What tells news from what was sent before, when the text also holds
    /// what is none, as a page's title.
    pub news: Option<String>,
}

/// An installed skill, as the agent that gets it reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFile {
    pub path: String,
    pub description: String,
}

/// What the runtime read of one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gathered {
    /// There is nothing beyond its name.
    Nothing,
    /// It could not be read now: what was delivered of it still counts.
    Unread,
    /// The agent that runs there, with its latest messages, each with whether
    /// a person wrote it; none when they could not be read.
    Agent {
        name: &'static str,
        messages: Option<Vec<(bool, String)>>,
    },
    Shown(Shown),
    Skill(SkillFile),
}

/// What an agent was given in this conversation, item by item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delivered(Vec<DeliveredItem>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeliveredItem {
    key: String,
    heading: String,
    mark: String,
    news: Vec<String>,
}

impl Delivered {
    fn get(&self, key: &str) -> Option<&DeliveredItem> {
        self.0.iter().find(|item| item.key == key)
    }
}

/// The text that goes with a prompt, and what the agent then was given.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextNews {
    pub text: Option<String>,
    pub delivered: Delivered,
}

/// An item with its content.
struct Item {
    key: String,
    heading: String,
    mark: String,
    /// In the order it grew; only what is new of it is sent again.
    parts: Vec<String>,
    /// What each part is compared by, when not by itself.
    news: Option<Vec<String>>,
    unread: bool,
    keep_end: bool,
    rest: Option<String>,
    skill: bool,
}

/// Everything that flows to `panel` and where its own context goes; nothing
/// for a panel that takes no prompts.
pub fn context_items(document: &Document, panel: &PanelId) -> Vec<ContextItem> {
    let takes_prompts = |panel: &Panel| panel.kind.takes_prompts();
    if !document.panels.get(panel).is_some_and(takes_prompts) {
        return Vec::new();
    }
    let sources = context_sources(document, panel);
    let sources = sources.iter().map(|source| match &source.content {
        FlowContent::Panel { id, .. } => ContextItem::Panel((*id).clone()),
        FlowContent::Note { text, author } => ContextItem::Note {
            key: source.key(),
            text: (*text).to_owned(),
            author: author.map(str::to_owned),
        },
        FlowContent::Skill(name) => ContextItem::Skill((*name).to_owned()),
    });
    let receivers = context_receivers(document, panel).into_iter();
    sources
        .chain(receivers.map(ContextItem::Receiver))
        .collect()
}

/// Where the panel's agent works, as its skills are named for it.
fn place(document: &Document, panel: &PanelId) -> String {
    let worktree = document.panels.get(panel).and_then(|p| p.worktree.as_ref());
    worktree.map_or(String::new(), |id| id.as_str().to_owned())
}

impl ContextItem {
    fn key(&self) -> String {
        match self {
            Self::Note { key, .. } => format!("from {key}"),
            Self::Skill(name) => format!("from skill {name}"),
            Self::Panel(id) => format!("from panel {}", id.as_str()),
            Self::Receiver(id) => format!("to panel {}", id.as_str()),
        }
    }

    /// What the document says of it, to tell a change without its content. A
    /// panel's title is no news: agents retitle their panels all the time.
    fn mark(
        &self,
        document: &Document,
        to: &PanelId,
        root: &str,
        installed: &dyn Fn(&str) -> bool,
    ) -> String {
        match self {
            Self::Note { text, .. } => text.clone(),
            Self::Skill(name) => format!("{} {}", place(document, to), installed(name)),
            Self::Panel(id) => document
                .panels
                .get(id)
                .and_then(|panel| reference_detail(panel, root))
                .unwrap_or_default(),
            Self::Receiver(_) => String::new(),
        }
    }

    fn with(self, gathered: Gathered, mark: String, document: &Document, root: &str) -> Item {
        let reference = |id: &PanelId| match document.panels.get(id) {
            Some(panel) => short_reference(id, panel, root, DETAIL_LIMIT),
            None => id.as_str().to_owned(),
        };
        let mut item = Item {
            key: self.key(),
            heading: String::new(),
            mark,
            parts: Vec::new(),
            news: None,
            unread: false,
            keep_end: false,
            rest: None,
            skill: false,
        };
        match self {
            Self::Note { text, author, .. } => {
                let author = author.map(|author| format!(" by {author}"));
                item.heading = format!("From a note{}:", author.unwrap_or_default());
                item.parts = vec![text];
                item.rest = Some("cate canvas note list".into());
            }
            Self::Skill(name) => {
                item.skill = true;
                let name = quoted(&name);
                (item.heading, item.parts) = match gathered {
                    Gathered::Skill(SkillFile { path, description }) => {
                        let about = match description.is_empty() {
                            true => String::new(),
                            false => format!(" About: {description}"),
                        };
                        let text = format!(
                            "Before work it applies to, read that file and follow it.{about}"
                        );
                        (format!("Skill {name} ({path}):"), vec![text])
                    }
                    _ => {
                        let text = "Its files are missing in this workspace, so it cannot be used.";
                        (format!("Skill {name}:"), vec![text.into()])
                    }
                };
            }
            Self::Panel(id) => {
                let reference = reference(&id);
                item.heading = format!("From {reference}");
                match gathered {
                    Gathered::Agent { name, messages } => {
                        item.heading = format!("From {name} in {reference}");
                        item.unread = messages.is_none();
                        let messages = messages.unwrap_or_default();
                        if !messages.is_empty() {
                            item.heading.push_str(", its conversation:");
                            item.keep_end = true;
                            item.rest = Some(format!("cate agent read {}", id.as_str()));
                        }
                        let messages = messages.into_iter();
                        item.parts = messages
                            .map(|(person, text)| {
                                format!("{}: {text}", if person { "User" } else { name })
                            })
                            .collect();
                    }
                    Gathered::Shown(shown) if !shown.text.is_empty() => {
                        item.heading.push_str(&format!(", {}:", shown.shows));
                        item.parts = vec![shown.text];
                        item.news = shown.news.map(|news| vec![news]);
                        item.keep_end = shown.keep_end;
                        item.rest = shown.rest;
                    }
                    Gathered::Unread => item.unread = true,
                    _ => {}
                }
            }
            Self::Receiver(id) => {
                item.heading = format!("Your context flows to: {}", reference(&id));
                let id = id.as_str();
                item.parts = vec![match gathered {
                    Gathered::Agent { name, .. } => format!(
                        "{name} runs there. Hand work to it with: cate agent send {id} \"<what to do>\""
                    ),
                    _ => format!(
                        "No agent runs there. Start one with: cate agent start --panel {id} \"<what to do>\""
                    ),
                }];
            }
        }
        item
    }
}

impl Item {
    fn news(&self) -> &[String] {
        self.news.as_deref().unwrap_or(&self.parts)
    }

    /// The parts that were not delivered yet, or none when nothing is new.
    fn new_parts(&self, before: Option<&DeliveredItem>) -> Option<&[String]> {
        let Some(before) = before else {
            return Some(&self.parts);
        };
        // Only the latest messages of a conversation are read, so what was
        // delivered may start before them, or after once more are read. The
        // longest run both have says how far it was delivered.
        let news = self.news();
        let starts =
            (0..before.news.len()).flat_map(|old| (0..news.len()).map(move |new| (old, new)));
        let runs = starts.map(|(old, new)| {
            let pairs = before.news[old..].iter().zip(&news[new..]);
            (pairs.take_while(|(old, new)| old == new).count(), new)
        });
        let longest = runs.max_by_key(|(length, new)| (*length, std::cmp::Reverse(*new)));
        let known = match longest {
            Some((length, new)) if length > 0 => new + length,
            _ => 0,
        };
        if known < news.len() {
            return Some(&self.parts[known..]);
        }
        (self.mark != before.mark).then_some(&[])
    }

    fn cut_note(&self) -> String {
        match &self.rest {
            Some(rest) => format!("[cut, read all of it with: {rest}]"),
            None => "[cut]".into(),
        }
    }

    fn cut(&self, text: &str, limit: usize) -> String {
        let length = text.chars().count();
        if length <= limit {
            return text.to_owned();
        }
        let at = |index: usize| {
            let found = text.char_indices().nth(index);
            found.map_or(text.len(), |(at, _)| at)
        };
        let note = self.cut_note();
        if self.keep_end {
            format!("{note}\n{}", &text[at(length - limit)..])
        } else {
            format!("{}\n{note}", &text[..at(limit)])
        }
    }
}

/// Divides `limit` evenly; what a short text leaves goes to longer ones.
fn shares(lengths: &[usize], limit: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..lengths.len()).collect();
    order.sort_by_key(|index| lengths[*index]);
    let (mut out, mut left) = (vec![0; lengths.len()], limit);
    for (done, index) in order.into_iter().enumerate() {
        out[index] = lengths[index].min(left / (lengths.len() - done));
        left -= out[index];
    }
    out
}

/// Nothing a page or a program printed ends the block early.
fn context_block(parts: &[String]) -> String {
    let content = parts.join("\n\n");
    let content = content.replace("</cate-context", "<\\/cate-context");
    format!("<cate-context>\n{content}\n</cate-context>")
}

impl Delivered {
    /// Whether context goes with the panel's next prompt, as far as the
    /// document tells. What an agent said or a terminal printed since is only
    /// read when the prompt goes.
    pub fn pending(
        &self,
        document: &Document,
        panel: &PanelId,
        root: &str,
        installed: &dyn Fn(&str) -> bool,
    ) -> bool {
        let mode = document.panels.get(panel).map(RelationContextMode::of);
        let items = context_items(document, panel);
        match mode {
            None | Some(RelationContextMode::Off) => false,
            Some(RelationContextMode::Auto) => {
                let keys: Vec<_> = items.iter().map(ContextItem::key).collect();
                items.iter().zip(&keys).any(|(item, key)| {
                    let before = self.get(key).map(|before| &before.mark);
                    before != Some(&item.mark(document, panel, root, installed))
                }) || self.0.iter().any(|before| !keys.contains(&before.key))
            }
            Some(_) => !items.is_empty(),
        }
    }

    /// The text of everything `gathered` for `panel` that is new, or all of
    /// it unless `news_only`. An item that could not be read counts as
    /// delivered as far as it was.
    pub fn compile(
        &self,
        document: &Document,
        panel: &PanelId,
        root: &str,
        gathered: Vec<(ContextItem, Gathered)>,
        news_only: bool,
    ) -> ContextNews {
        let items: Vec<Item> = gathered
            .into_iter()
            .map(|(item, gathered)| {
                let installed = matches!(gathered, Gathered::Skill(_));
                let mark = item.mark(document, panel, root, &|_| installed);
                item.with(gathered, mark, document, root)
            })
            .collect();
        let delivered = Delivered(
            items
                .iter()
                .map(|item| {
                    let known = self.get(&item.key).filter(|_| item.unread);
                    DeliveredItem {
                        key: item.key.clone(),
                        heading: item.heading.clone(),
                        mark: item.mark.clone(),
                        news: known
                            .map_or_else(|| item.news().to_vec(), |known| known.news.clone()),
                    }
                })
                .collect(),
        );
        let nothing = Delivered::default();
        let before = if news_only { self } else { &nothing };
        let news: Vec<(&Item, String)> = items
            .iter()
            .filter_map(|item| {
                let before = before.get(&item.key);
                if item.unread && before.is_some() {
                    return None;
                }
                Some((item, item.new_parts(before)?.join("\n\n")))
            })
            .collect();
        let gone = before
            .0
            .iter()
            .filter(|old| delivered.get(&old.key).is_none());
        let gone: Vec<String> = gone
            .map(|old| {
                let heading = old.heading.strip_suffix(':').unwrap_or(&old.heading);
                format!("No longer connected: {heading}")
            })
            .collect();
        let chars = |text: &String| text.chars().count();
        // What stands around the content takes its room from it.
        let content = news.iter().filter(|(item, _)| !item.skill);
        let around = content.map(|(item, _)| chars(&item.heading) + chars(&item.cut_note()));
        let around = around.sum::<usize>() + gone.iter().map(chars).sum::<usize>();
        let room = |skill: bool| {
            let group = news.iter().filter(|(item, _)| item.skill == skill);
            let lengths: Vec<_> = group.map(|(_, text)| chars(text)).collect();
            let limit = match skill {
                true => SKILLS_LIMIT,
                false => CONTENT_LIMIT.saturating_sub(around),
            };
            shares(&lengths, limit).into_iter()
        };
        let (mut skills, mut contents) = (room(true), room(false));
        let mut blocks: Vec<String> = Vec::new();
        for (item, text) in &news {
            let limits = if item.skill {
                &mut skills
            } else {
                &mut contents
            };
            let limit = limits.next().unwrap_or(0);
            blocks.push(match text.is_empty() {
                true => item.heading.clone(),
                false => format!("{}\n{}", item.heading, item.cut(text, limit)),
            });
        }
        blocks.extend(gone);
        let text = (!blocks.is_empty()).then(|| {
            blocks.insert(0, INTRO.to_owned());
            context_block(&blocks)
        });
        ContextNews { text, delivered }
    }
}

/// The files of the editors whose context flows to `panel`, each of them open
/// text an agent shares; none for an editor without a file.
pub fn shared_editors(document: &Document, panel: &PanelId) -> Vec<(PanelId, Option<FilePath>)> {
    let ids = super::context_panels(document, panel).into_iter();
    ids.filter_map(|id| {
        let editor = document.panels.get(&id)?;
        (editor.kind == crate::PanelKind::Editor).then(|| {
            let file = editor.editor_file_path();
            (id, file)
        })
    })
    .collect()
}
