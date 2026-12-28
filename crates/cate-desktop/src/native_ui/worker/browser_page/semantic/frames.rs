//! `cate browser` over the page's frames, of any site. Each document runs the
//! automation on its own; here its answers are put together and its places
//! taken into the page's viewport.
use super::{AUTOMATION, Page, Reply, parse};
use cate_desktop::PageScrollOutcome;
use cate_protocol::browser_host::MAX_PAGE_SCRIPT_BYTES;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, io};

/// An element id is the number of its frame times this, plus its own.
const FRAME_IDS: u64 = 1_000_000;
/// What the lines of the frames may take of the script of a snapshot.
const MAX_INSERTED_BYTES: usize = MAX_PAGE_SCRIPT_BYTES / 2;
/// Matching elements a message about several of them lists.
const LISTED: usize = 10;

#[derive(Clone, Deserialize)]
struct Frame {
    frame: u32,
    parent: u32,
    owner: Option<Owner>,
}

/// Its element in the parent document.
#[derive(Clone, Deserialize)]
struct Owner {
    id: u32,
    x: f64,
    y: f64,
    shown: bool,
}

pub(super) fn script(frame: u32, call: &str, arguments: &Value) -> String {
    format!(
        "(() => {{\nconst CATE_FRAME = {frame};\n{AUTOMATION}\nreturn A.{call}({arguments});\n}})()"
    )
}

fn owner_function() -> String {
    format!("function (CATE_FRAME) {{\n{AUTOMATION}\nreturn A.frameOwner(this);\n}}")
}

type Answered = io::Result<Result<Reply, PageScrollOutcome>>;

macro_rules! reply {
    ($call:expr) => {
        match $call? {
            Ok(reply) => reply,
            Err(outcome) => return Ok(Err(outcome)),
        }
    };
}

fn target<'a>(call: &str, arguments: &'a Value) -> Option<&'a Value> {
    match call {
        "check" => arguments.pointer("/condition/target"),
        _ => arguments.get("target"),
    }
}

impl Page<'_> {
    pub(super) async fn call(&self, call: &str, arguments: Value) -> Answered {
        let frames = match self
            .source
            .frame_script(self.launch, self.frame, None, owner_function())
            .await?
        {
            Ok(json) => serde_json::from_str::<Vec<Frame>>(&json)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "browser page frames"))?,
            Err(outcome) => return Ok(Err(outcome)),
        };
        // Frames nobody sees are left out.
        let mut shown = vec![0];
        let frames: Vec<_> = frames
            .into_iter()
            .filter(|frame| {
                let seen = frame.owner.as_ref().is_some_and(|owner| owner.shown)
                    && shown.contains(&frame.parent);
                if seen {
                    shown.push(frame.frame);
                }
                seen
            })
            .collect();
        if frames.is_empty() {
            return self.in_frame(0, call, &arguments).await;
        }
        match call {
            "snapshot" => self.whole_snapshot(&frames, arguments).await,
            "find" => self.find(&frames, arguments).await,
            "check" if arguments.pointer("/condition/kind") == Some(&json!("text")) => {
                let main = reply!(self.in_frame(0, call, &arguments).await);
                if !main.ok {
                    for frame in &frames {
                        if let Ok(reply) = self.in_frame(frame.frame, call, &arguments).await?
                            && reply.ok
                        {
                            return Ok(Ok(reply));
                        }
                    }
                }
                Ok(Ok(main))
            }
            _ => {
                let target = target(call, &arguments);
                let number = match target.and_then(|target| target["kind"].as_str()) {
                    Some("element") => target
                        .and_then(|target| target["id"].as_u64())
                        .and_then(|id| u32::try_from(id / FRAME_IDS).ok())
                        .filter(|number| frames.iter().any(|frame| frame.frame == *number))
                        .unwrap_or(0),
                    Some("locator") => {
                        let locator = target.map(|target| target["locator"].clone());
                        let found = reply!(self.matching(&frames, locator).await);
                        match found.as_slice() {
                            [] => 0,
                            [(number, _)] => *number,
                            several => {
                                let lines: Vec<_> =
                                    several.iter().flat_map(|(_, lines)| lines).collect();
                                return Ok(Ok(Reply {
                                    message: format!(
                                        "{} elements match; pick an id or narrow with --role or \
                                         --exact:\n{}",
                                        lines.len(),
                                        lines
                                            .iter()
                                            .take(LISTED)
                                            .map(|line| line.as_str())
                                            .collect::<Vec<_>>()
                                            .join("\n")
                                    ),
                                    ..Reply::default()
                                }));
                            }
                        }
                    }
                    _ => 0,
                };
                let reply = reply!(self.in_frame(number, call, &arguments).await);
                if number == 0 || call != "locate" || !reply.ok || reply.chosen == Some(true) {
                    return Ok(Ok(reply));
                }
                self.placed(number, reply).await
            }
        }
    }

    async fn in_frame(&self, number: u32, call: &str, arguments: &Value) -> Answered {
        let script = script(number, call, arguments);
        let evaluated = match number {
            0 => {
                self.source
                    .evaluate(self.launch, self.frame, script)
                    .await?
            }
            _ => {
                self.source
                    .frame_script(self.launch, self.frame, Some(number), script)
                    .await?
            }
        };
        Ok(match evaluated {
            Ok(json) => Ok(parse(&json)?),
            Err(outcome) => Err(outcome),
        })
    }

    /// The frames holding elements of this locator, with their lines. A frame
    /// that just left the page holds none.
    async fn matching(
        &self,
        frames: &[Frame],
        locator: Option<Value>,
    ) -> io::Result<Result<Vec<(u32, Vec<String>)>, PageScrollOutcome>> {
        let arguments = json!({ "locator": locator });
        let mut found = Vec::new();
        for number in [0]
            .into_iter()
            .chain(frames.iter().map(|frame| frame.frame))
        {
            let reply = match self.in_frame(number, "matching", &arguments).await? {
                Ok(reply) => reply,
                Err(outcome) if number == 0 => return Ok(Err(outcome)),
                Err(_) => continue,
            };
            if let Some(lines) = reply.lines.filter(|lines| !lines.is_empty()) {
                found.push((number, lines));
            }
        }
        Ok(Ok(found))
    }

    async fn find(&self, frames: &[Frame], arguments: Value) -> Answered {
        let found = reply!(
            self.matching(frames, Some(arguments["locator"].clone()))
                .await
        );
        if found.is_empty() {
            return self.in_frame(0, "find", &arguments).await;
        }
        let lines: Vec<_> = found.into_iter().flat_map(|(_, lines)| lines).collect();
        Ok(Ok(Reply {
            ok: true,
            text: Some(lines.join("\n")),
            ..Reply::default()
        }))
    }

    /// A snapshot with the lines of every frame under its element.
    async fn whole_snapshot(&self, frames: &[Frame], mut arguments: Value) -> Answered {
        let root = arguments["element"]
            .as_u64()
            .and_then(|id| u32::try_from(id / FRAME_IDS).ok())
            .filter(|number| frames.iter().any(|frame| frame.frame == *number))
            .unwrap_or(0);
        let mut inserted: HashMap<u32, Vec<Value>> = HashMap::new();
        let mut left = MAX_INSERTED_BYTES;
        // Parents come before their frames, so the deepest are read first.
        for frame in frames.iter().rev() {
            let Some(owner) = &frame.owner else { continue };
            if frame.frame == root {
                continue;
            }
            let inner = inserted.remove(&frame.frame).unwrap_or_default();
            let lines = match self
                .in_frame(frame.frame, "frameLines", &json!({ "frames": inner }))
                .await?
            {
                Ok(reply) => reply.lines.unwrap_or_default(),
                // It left the page meanwhile.
                Err(_) => continue,
            };
            let lines: Vec<_> = lines
                .into_iter()
                .take_while(|line| {
                    let size = line.len() + 4;
                    let fits = size <= left;
                    left = left.saturating_sub(size);
                    fits
                })
                .collect();
            inserted
                .entry(frame.parent)
                .or_default()
                .push(json!({ "owner": owner.id, "lines": lines }));
        }
        arguments["frames"] = inserted.remove(&root).unwrap_or_default().into();
        self.in_frame(root, "snapshot", &arguments).await
    }

    /// A place in a frame's viewport, in the page's. Each document above has
    /// to let a click through to it.
    async fn placed(&self, mut number: u32, mut reply: Reply) -> Answered {
        // Scrolling to the element moved the frames.
        let frames = match self
            .source
            .frame_script(self.launch, self.frame, None, owner_function())
            .await?
        {
            Ok(json) => serde_json::from_str::<Vec<Frame>>(&json).unwrap_or_default(),
            Err(outcome) => return Ok(Err(outcome)),
        };
        while number != 0 {
            let above = frames
                .iter()
                .find(|frame| frame.frame == number)
                .and_then(|frame| Some((frame.parent, frame.owner.as_ref()?)));
            let (Some((parent, owner)), Some(x), Some(y)) = (above, reply.x, reply.y) else {
                return Ok(Ok(Reply {
                    message: "the frame left the page".into(),
                    retry: true,
                    ..Reply::default()
                }));
            };
            let (x, y) = (x + owner.x, y + owner.y);
            let through = reply!(
                self.in_frame(
                    parent,
                    "reaches",
                    &json!({ "id": owner.id, "x": x, "y": y })
                )
                .await
            );
            if !through.ok {
                return Ok(Ok(through));
            }
            (reply.x, reply.y, reply.width) = (Some(x), Some(y), through.width);
            number = parent;
        }
        Ok(Ok(reply))
    }
}
