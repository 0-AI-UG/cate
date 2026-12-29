//! The documents of a page: its own and those of its frames, of any site. A
//! script runs in one of them over Chromium's own channel.
use super::{Page, get};
use cate_protocol::browser_host::ProbeFrameStatus;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc, sync::mpsc::SyncSender};

/// Frames one page operation looks into.
const MAX_FRAMES: usize = 64;
/// Numbers stay below what an element id has room for.
const MAX_FRAME_NUMBER: u32 = 4000;
const MAX_DEPTH: u8 = 8;

/// The main world of one frame's document.
#[derive(Clone)]
struct Document {
    session: Option<String>,
    context: i64,
    frame: String,
    number: u32,
}

#[derive(Default)]
pub(super) struct Frames {
    documents: Vec<Document>,
    last: u32,
}

impl Frames {
    pub(super) fn heard(&mut self, session: Option<&str>, method: &str, params: &Value) {
        let here = |document: &Document| document.session.as_deref() == session;
        match method {
            "Runtime.executionContextCreated" => {
                let context = &params["context"];
                if context["auxData"]["isDefault"] == true
                    && let (Some(id), Some(frame)) = (
                        context["id"].as_i64(),
                        context["auxData"]["frameId"].as_str(),
                    )
                {
                    // The process of the parent may tell of the empty document
                    // it held only after that of the site told of its own.
                    self.documents
                        .retain(|document| !(here(document) && document.frame == frame));
                    self.last = self.last % MAX_FRAME_NUMBER + 1;
                    self.documents.push(Document {
                        session: session.map(str::to_owned),
                        context: id,
                        frame: frame.to_owned(),
                        number: self.last,
                    });
                }
            }
            "Runtime.executionContextDestroyed" => {
                let id = params["executionContextId"].as_i64();
                self.documents
                    .retain(|document| !(here(document) && Some(document.context) == id));
            }
            "Runtime.executionContextsCleared" => {
                self.documents.retain(|document| !here(document));
            }
            "Target.detachedFromTarget" => {
                if let Some(child) = params["sessionId"].as_str() {
                    self.documents
                        .retain(|document| document.session.as_deref() != Some(child));
                }
            }
            _ => {}
        }
    }
}

/// A frame below the main one, and the document that holds its element.
struct Child {
    document: Document,
    parent: Document,
    /// The parent's number as the desktop knows it: 0 for the main frame.
    parent_number: u32,
    depth: u8,
}

struct Listing {
    found: Vec<(u8, u32, u32, Value)>,
    left: usize,
    reply: SyncSender<Result<String, ProbeFrameStatus>>,
}

impl Listing {
    fn done(&mut self) {
        // Parents come before their frames.
        self.found
            .sort_by_key(|(depth, frame, _, _)| (*depth, *frame));
        let frames: Vec<_> = self
            .found
            .drain(..)
            .map(|(_, frame, parent, owner)| {
                json!({ "frame": frame, "parent": parent, "owner": owner })
            })
            .collect();
        drop(self.reply.send(Ok(Value::from(frames).to_string())));
    }
}

fn answer(listing: &Rc<RefCell<Listing>>, found: Option<(u8, u32, u32, Value)>) {
    let mut listing = listing.borrow_mut();
    listing.found.extend(found);
    listing.left -= 1;
    if listing.left == 0 {
        listing.done();
    }
}

impl Page {
    fn child_frames(&self) -> Vec<Child> {
        let documents = self.frames.borrow().documents.clone();
        let parents = self.logins.borrow();
        let main = |document: &Document| {
            document.session.is_none() && parents.parent_of(&document.frame).is_none()
        };
        let mut children = Vec::new();
        for document in &documents {
            let Some(parent) = parents
                .parent_of(&document.frame)
                .and_then(|parent| documents.iter().find(|held| held.frame == parent))
            else {
                continue;
            };
            let mut depth = 1;
            let mut above = parent;
            while !main(above) && depth < MAX_DEPTH {
                let Some(next) = parents
                    .parent_of(&above.frame)
                    .and_then(|parent| documents.iter().find(|held| held.frame == parent))
                else {
                    break;
                };
                above = next;
                depth += 1;
            }
            if main(above) && children.len() < MAX_FRAMES {
                children.push(Child {
                    document: document.clone(),
                    parent: parent.clone(),
                    parent_number: if main(parent) { 0 } else { parent.number },
                    depth,
                });
            }
        }
        children
    }

    /// Calls `function` on the element of every child frame, in the document
    /// holding it, with that document's number. What it returns is `owner`.
    pub(in super::super) fn list_frames(
        &self,
        navigation: u64,
        function: String,
        reply: SyncSender<Result<String, ProbeFrameStatus>>,
    ) {
        if let Err(status) = self.current(navigation) {
            return drop(reply.send(Err(status)));
        }
        let mut sessions: Vec<_> = (self.frames.borrow().documents.iter())
            .map(|document| document.session.clone())
            .collect();
        sessions.sort();
        sessions.dedup();
        if sessions.is_empty() {
            return self.list_known(function, reply);
        }
        let left = Rc::new(std::cell::Cell::new(sessions.len()));
        let waiting = Rc::new(RefCell::new(Some((function, reply))));
        for session in sessions {
            let (key, left, waiting) = (self.key, left.clone(), waiting.clone());
            self.call_in(
                session.as_deref(),
                "Page.getFrameTree",
                json!({}),
                move |tree| {
                    let Some(page) = get(key) else { return };
                    if let Some(tree) = tree {
                        page.logins.borrow_mut().note_tree(&tree["frameTree"]);
                    }
                    left.set(left.get() - 1);
                    if left.get() == 0
                        && let Some((function, reply)) = waiting.borrow_mut().take()
                    {
                        page.list_known(function, reply);
                    }
                },
            );
        }
    }

    fn list_known(&self, function: String, reply: SyncSender<Result<String, ProbeFrameStatus>>) {
        let children = self.child_frames();
        let listing = Rc::new(RefCell::new(Listing {
            found: Vec::new(),
            left: children.len(),
            reply,
        }));
        if children.is_empty() {
            return listing.borrow_mut().done();
        }
        for child in children {
            self.ask_owner(child, function.clone(), listing.clone());
        }
    }

    fn ask_owner(&self, child: Child, function: String, listing: Rc<RefCell<Listing>>) {
        let key = self.key;
        let session = child.parent.session.clone();
        self.owner_of(session.clone(), child.document.frame.clone(), move |node| {
            let (Some(page), Some(node)) = (get(key), node) else {
                return answer(&listing, None);
            };
            let params = json!({
                "backendNodeId": node, "executionContextId": child.parent.context,
            });
            page.call_in(
                session.clone().as_deref(),
                "DOM.resolveNode",
                params,
                move |resolved| {
                    let object = resolved
                        .as_ref()
                        .and_then(|resolved| resolved["object"]["objectId"].as_str());
                    let (Some(page), Some(object)) = (get(key), object) else {
                        return answer(&listing, None);
                    };
                    let params = json!({
                        "objectId": object,
                        "functionDeclaration": function,
                        "arguments": [{ "value": child.parent_number }],
                        "returnByValue": true,
                        "silent": true,
                    });
                    page.call_in(
                        session.as_deref(),
                        "Runtime.callFunctionOn",
                        params,
                        move |called| {
                            let found = called.and_then(|mut called| {
                                (called["exceptionDetails"].is_null()).then(|| {
                                    (
                                        child.depth,
                                        child.document.number,
                                        child.parent_number,
                                        called["result"]["value"].take(),
                                    )
                                })
                            });
                            answer(&listing, found);
                        },
                    );
                },
            );
        });
    }

    /// As `evaluate`, in the frame of this number.
    pub(in super::super) fn evaluate_frame(
        &self,
        navigation: u64,
        frame: u32,
        script: &str,
        reply: SyncSender<Result<String, ProbeFrameStatus>>,
    ) {
        if let Err(status) = self.current(navigation) {
            return drop(reply.send(Err(status)));
        }
        let document = (self.frames.borrow().documents.iter())
            .find(|document| document.number == frame)
            .cloned();
        let Some(document) = document else {
            return drop(reply.send(Err(ProbeFrameStatus::Unavailable)));
        };
        self.script_in(
            document.session.as_deref(),
            Some(document.context),
            script,
            move |result| drop(reply.send(result)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn created(frames: &mut Frames, session: Option<&str>, frame: &str, id: i64) {
        let auxiliary = json!({ "isDefault": true, "frameId": frame });
        frames.heard(
            session,
            "Runtime.executionContextCreated",
            &json!({ "context": { "id": id, "auxData": auxiliary } }),
        );
    }

    #[test]
    fn a_late_word_of_the_empty_document_leaves_that_of_the_site() {
        let mut frames = Frames::default();
        created(&mut frames, Some("site"), "inner", 1);
        created(&mut frames, None, "inner", 2);
        created(&mut frames, None, "main", 1);
        frames.heard(
            None,
            "Runtime.executionContextDestroyed",
            &json!({ "executionContextId": 2 }),
        );
        let held: Vec<_> = (frames.documents.iter())
            .map(|document| (document.session.as_deref(), document.frame.as_str()))
            .collect();
        assert_eq!(held, [(Some("site"), "inner"), (None, "main")]);

        // Another document of the same process takes the place of the last.
        created(&mut frames, Some("site"), "inner", 3);
        assert_eq!(frames.documents.len(), 2);
    }
}
