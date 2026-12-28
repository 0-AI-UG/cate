//! Saved logins in a page. A script in an isolated world of every frame, which
//! the page's own scripts neither see nor call, reports the field a login goes
//! into and the logins that are sent off, and fills what the desktop gives it.
//! It reaches frames of other sites over sessions of the same channel.
use super::{Page, get};
use cate_protocol::{
    browser_host::{LoginCommand, LoginReply, PageLogin, PageSubmitted, ProbeFrameStatus},
    browser_password_rpc::{Secret, secure_login_origin},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::mpsc::SyncSender,
};

const SCRIPT: &str = include_str!("logins.js");
const NO_PASSKEYS: &str = include_str!("passkeys.js");
const WORLD: &str = "cate-passwords";
const BINDING: &str = "__cateLogin";
/// How long input of an agent counts whose end never comes.
const AGENT_INPUT_AT_MOST_MS: i64 = 5_000;
/// Logins sent off and not yet told of.
const MAX_SUBMITTED: usize = 4;
/// Fields handed out and still good.
const MAX_FIELDS: usize = 64;

pub(in super::super) type LoginAnswer = Result<LoginReply, ProbeFrameStatus>;

/// `None` is the session of the page itself.
type Session = Option<String>;

#[derive(Clone)]
struct World {
    session: Session,
    context: i64,
    frame: String,
}

#[derive(Default)]
pub(super) struct Logins {
    worlds: Vec<World>,
    /// Each frame's parent.
    parents: HashMap<String, String>,
    /// The fields handed to the desktop, each with its number in its world.
    fields: VecDeque<(u64, Session, i64, u64)>,
    last_field: u64,
    /// Grows whenever the focus changes, so a late answer is dropped.
    revision: u64,
    focus: Option<PageLogin>,
    /// The world whose field the offer is for, or is being placed for. The
    /// frames tell of themselves in no particular order.
    offering: Option<(Session, i64)>,
    submitted: VecDeque<PageSubmitted>,
    sequence: u64,
    /// The delivery of an agent's input that is under way, by number.
    agent: Option<u64>,
    deliveries: u64,
    /// Waits for the page to have handled that input.
    ending: Option<SyncSender<LoginAnswer>>,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Told {
    Focus {
        field: u64,
        origin: String,
        left: i32,
        bottom: i32,
    },
    Dismiss,
    Submit {
        origin: String,
        username: String,
        password: Secret,
        username_element: String,
        password_element: String,
    },
}

impl Logins {
    fn session_of(&self, frame: &str) -> Option<Session> {
        let world = self.worlds.iter().rev().find(|world| world.frame == frame);
        world.map(|world| world.session.clone())
    }

    /// The frame at the top of this session.
    fn root_of(&self, session: &Session) -> Option<&World> {
        self.worlds.iter().rev().find(|world| {
            &world.session == session
                && (self.parents.get(&world.frame))
                    .is_none_or(|parent| self.session_of(parent).as_ref() != Some(session))
        })
    }

    fn field(&mut self, session: Session, context: i64, number: u64) -> u64 {
        let known = self
            .fields
            .iter()
            .find(|held| held.1 == session && held.2 == context && held.3 == number);
        if let Some(held) = known {
            return held.0;
        }
        if self.fields.len() == MAX_FIELDS {
            self.fields.pop_front();
        }
        self.last_field += 1;
        self.fields
            .push_back((self.last_field, session, context, number));
        self.last_field
    }

    fn forget(&mut self, gone: impl Fn(&Session, i64) -> bool) {
        self.worlds
            .retain(|world| !gone(&world.session, world.context));
        self.fields.retain(|held| !gone(&held.1, held.2));
        if let Some((session, context)) = self.offering.clone()
            && gone(&session, context)
        {
            self.withdraw();
        }
    }

    /// The field of this world takes the keyboard. Gives the number of the
    /// offer to place.
    fn take_over(&mut self, session: Session, context: i64) -> u64 {
        self.withdraw();
        self.offering = Some((session, context));
        self.revision
    }

    /// The world says its field has let go. Another's offer is none of its
    /// business. Whether an offer was shown.
    fn dismiss(&mut self, session: &Session, context: i64) -> bool {
        let own = matches!(&self.offering, Some((of, at)) if of == session && *at == context);
        own && self.withdraw()
    }

    fn withdraw(&mut self) -> bool {
        self.revision += 1;
        self.offering = None;
        self.focus.take().is_some()
    }

    /// Records the frames of `Page.getFrameTree`. A frame attached while the
    /// page's first document loaded may not have been told.
    pub(super) fn note_tree(&mut self, tree: &Value) {
        let parent = tree["frame"]["id"].as_str();
        for child in tree["childFrames"].as_array().into_iter().flatten() {
            if let (Some(parent), Some(frame)) = (parent, child["frame"]["id"].as_str()) {
                self.parents.insert(frame.to_owned(), parent.to_owned());
            }
            self.note_tree(child);
        }
    }

    pub(super) fn parent_of(&self, frame: &str) -> Option<&str> {
        self.parents.get(frame).map(String::as_str)
    }

    pub(super) fn focus(&self) -> Option<PageLogin> {
        self.focus.clone()
    }

    pub(super) fn take_submitted(&mut self) -> Option<PageSubmitted> {
        self.submitted.pop_front()
    }
}

type Shared<T> = Rc<RefCell<T>>;

impl Page {
    /// Watches the frames of this session for login fields.
    pub(super) fn watch_logins(&self, session: Option<&str>) {
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Runtime.enable", json!({})),
            (
                "Runtime.addBinding",
                json!({ "name": BINDING, "executionContextName": WORLD }),
            ),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": SCRIPT, "worldName": WORLD, "runImmediately": true }),
            ),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": NO_PASSKEYS, "runImmediately": true }),
            ),
            (
                "Target.setAutoAttach",
                json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
            ),
        ] {
            self.call_in(session, method, params, |_| {});
        }
    }

    /// What Chromium tells on the channel about frames.
    pub(super) fn frame_news(&self, session: Option<&str>, method: &str, params: &Value) {
        self.frames.borrow_mut().heard(session, method, params);
        let session: Session = session.map(str::to_owned);
        let text = |value: &Value| value.as_str().map(str::to_owned);
        match method {
            "Runtime.executionContextCreated" => {
                let context = &params["context"];
                if context["name"] == WORLD
                    && let (Some(id), Some(frame)) =
                        (context["id"].as_i64(), text(&context["auxData"]["frameId"]))
                {
                    self.logins.borrow_mut().worlds.push(World {
                        session,
                        context: id,
                        frame,
                    });
                }
            }
            "Runtime.executionContextDestroyed" => {
                let Some(id) = params["executionContextId"].as_i64() else {
                    return;
                };
                let ours = (self.logins.borrow().worlds.iter())
                    .any(|world| world.session == session && world.context == id);
                if ours {
                    self.logins
                        .borrow_mut()
                        .forget(|of, context| *of == session && context == id);
                    self.changed();
                }
            }
            "Runtime.executionContextsCleared" => {
                self.logins.borrow_mut().forget(|of, _| *of == session);
                self.changed();
            }
            "Page.frameAttached" => {
                if let (Some(frame), Some(parent)) =
                    (text(&params["frameId"]), text(&params["parentFrameId"]))
                {
                    self.logins.borrow_mut().parents.insert(frame, parent);
                }
            }
            "Page.frameDetached" if params["reason"] != "swap" => {
                if let Some(frame) = params["frameId"].as_str() {
                    self.logins.borrow_mut().parents.remove(frame);
                }
            }
            "WebAudio.contextCreated" | "WebAudio.contextChanged" => {
                let context = &params["context"];
                if let Some(id) = context["contextId"].as_str() {
                    let mut sounding = self.sounding.borrow_mut();
                    if context["contextState"] == "running" {
                        sounding.insert(id.to_owned());
                    } else {
                        sounding.remove(id);
                    }
                }
            }
            "WebAudio.contextWillBeDestroyed" => {
                if let Some(id) = params["contextId"].as_str() {
                    self.sounding.borrow_mut().remove(id);
                }
            }
            _ if method.starts_with("Network.") => {
                self.log
                    .borrow_mut()
                    .network(session.as_deref(), method, params);
            }
            "Target.attachedToTarget" => {
                if params["targetInfo"]["type"] == "iframe"
                    && let Some(child) = params["sessionId"].as_str()
                {
                    let target = &params["targetInfo"];
                    if let (Some(frame), Some(parent)) =
                        (text(&target["targetId"]), text(&target["parentFrameId"]))
                    {
                        self.logins.borrow_mut().parents.insert(frame, parent);
                    }
                    self.watch_requests(Some(child));
                    self.watch_logins(Some(child));
                }
            }
            "Target.detachedFromTarget" => {
                let child = text(&params["sessionId"]);
                if child.is_some() {
                    self.logins.borrow_mut().forget(|of, _| *of == child);
                    self.changed();
                }
            }
            "Runtime.bindingCalled" if params["name"] == BINDING => {
                let (Some(context), Some(payload)) = (
                    params["executionContextId"].as_i64(),
                    params["payload"].as_str(),
                ) else {
                    return;
                };
                if let Ok(told) = serde_json::from_str(payload) {
                    self.login_told(session, context, told);
                }
            }
            _ => {}
        }
    }

    fn login_told(&self, session: Session, context: i64, told: Told) {
        let Some(frame) = (self.logins.borrow().worlds.iter())
            .find(|world| world.session == session && world.context == context)
            .map(|world| world.frame.clone())
        else {
            return;
        };
        match told {
            Told::Dismiss => {
                if self.logins.borrow_mut().dismiss(&session, context) {
                    self.changed();
                }
            }
            Told::Focus {
                field,
                origin,
                left,
                bottom,
            } => {
                let (revision, field) = {
                    let mut logins = self.logins.borrow_mut();
                    let revision = logins.take_over(session.clone(), context);
                    let field = logins.field(session, context, field);
                    (revision, field)
                };
                let Some(origin) = secure_login_origin(&origin) else {
                    return self.changed();
                };
                let key = self.key;
                self.offset_of(frame, (0.0, 0.0), 0, move |offset| {
                    let (Some(page), Some((x, y))) = (get(key), offset) else {
                        return;
                    };
                    let (width, height, _) = page.view();
                    let mut logins = page.logins.borrow_mut();
                    if logins.revision != revision {
                        return;
                    }
                    logins.focus = Some(PageLogin {
                        field,
                        asked: revision,
                        origin,
                        left: left.saturating_add(x as i32),
                        bottom: bottom.saturating_add(y as i32),
                        viewport_width: width.clamp(0, u16::MAX.into()) as u16,
                        viewport_height: height.clamp(0, u16::MAX.into()) as u16,
                    });
                    drop(logins);
                    page.changed();
                });
            }
            Told::Submit {
                origin,
                username,
                password,
                username_element,
                password_element,
            } => {
                let Some(origin) = secure_login_origin(&origin) else {
                    return;
                };
                let mut logins = self.logins.borrow_mut();
                logins.sequence += 1;
                let sequence = logins.sequence;
                let agent = logins.agent.is_some();
                // A click and the form it submits tell of the same login.
                if let Some(last) = logins.submitted.back_mut()
                    && last.origin == origin
                    && last.username == username
                    && last.password == password
                {
                    return;
                }
                if logins.submitted.len() == MAX_SUBMITTED {
                    logins.submitted.pop_front();
                }
                logins.submitted.push_back(PageSubmitted {
                    sequence,
                    origin,
                    username,
                    password,
                    username_element,
                    password_element,
                    agent,
                });
                drop(logins);
                self.changed();
            }
        }
    }

    /// Where the viewport of `frame` begins in that of the page.
    fn offset_of(
        &self,
        frame: String,
        sum: (f64, f64),
        depth: u8,
        then: impl FnOnce(Option<(f64, f64)>) + 'static,
    ) {
        let logins = self.logins.borrow();
        let Some(parent) = logins.parents.get(&frame).cloned() else {
            drop(logins);
            return then(Some(sum));
        };
        let Some(session) = logins.session_of(&parent).filter(|_| depth < 8) else {
            drop(logins);
            return then(None);
        };
        // Boxes are measured from the top of their session.
        let Some(root) = logins.root_of(&session).map(|world| world.frame.clone()) else {
            drop(logins);
            return then(None);
        };
        drop(logins);
        let key = self.key;
        self.owner_of(session.clone(), frame, move |node| {
            let (Some(page), Some(node)) = (get(key), node) else {
                return then(None);
            };
            page.call_in(
                session.as_deref(),
                "DOM.getBoxModel",
                json!({ "backendNodeId": node }),
                move |model| {
                    let corner = model.as_ref().and_then(|model| {
                        let quad = model["model"]["content"].as_array()?;
                        Some((quad.first()?.as_f64()?, quad.get(1)?.as_f64()?))
                    });
                    match (get(key), corner) {
                        (Some(page), Some((x, y))) => {
                            page.offset_of(root, (sum.0 + x, sum.1 + y), depth + 1, then);
                        }
                        _ => then(None),
                    }
                },
            );
        });
    }

    /// The element that holds `frame`, in the session of its parent.
    pub(super) fn owner_of(
        &self,
        session: Session,
        frame: String,
        then: impl FnOnce(Option<i64>) + 'static,
    ) {
        let key = self.key;
        self.call_in(
            session.clone().as_deref(),
            "DOM.enable",
            json!({}),
            move |_| {
                let Some(page) = get(key) else {
                    return then(None);
                };
                page.call_in(
                    session.as_deref(),
                    "DOM.getFrameOwner",
                    json!({ "frameId": frame }),
                    move |owner| then(owner.and_then(|owner| owner["backendNodeId"].as_i64())),
                );
            },
        );
    }

    /// Whether the person can see the frame of this world.
    fn shown(&self, frame: String, then: impl FnOnce(bool) + 'static) {
        let logins = self.logins.borrow();
        let Some(parent) = logins.parents.get(&frame).cloned() else {
            drop(logins);
            return then(true);
        };
        let Some(session) = logins.session_of(&parent) else {
            drop(logins);
            return then(false);
        };
        drop(logins);
        let key = self.key;
        self.owner_of(session.clone(), frame, move |node| {
            let (Some(page), Some(node)) = (get(key), node) else {
                return then(false);
            };
            page.call_in(
                session.clone().as_deref(),
                "DOM.resolveNode",
                json!({ "backendNodeId": node }),
                move |resolved| {
                    let object = resolved.and_then(|resolved| {
                        resolved["object"]["objectId"].as_str().map(str::to_owned)
                    });
                    let (Some(page), Some(object)) = (get(key), object) else {
                        return then(false);
                    };
                    let visible = "function () { const rect = this.getBoundingClientRect(); \
                        return rect.width > 0 && rect.height > 0 && this.checkVisibility(\
                        { opacityProperty: true, visibilityProperty: true }); }";
                    page.call_in(
                        session.as_deref(),
                        "Runtime.callFunctionOn",
                        json!({ "objectId": object, "functionDeclaration": visible,
                            "returnByValue": true }),
                        move |answer| {
                            let seen =
                                answer.is_some_and(|answer| answer["result"]["value"] == true);
                            match get(key) {
                                Some(page) if seen => page.shown(parent, then),
                                _ => then(false),
                            }
                        },
                    );
                },
            );
        });
    }

    /// Calls `function` of the script in this world and gives what it returns.
    fn in_world(
        &self,
        world: (&Session, i64),
        function: &str,
        arguments: &Value,
        then: impl FnOnce(Option<Value>) + 'static,
    ) {
        let arguments = arguments.to_string();
        let expression = format!("__cateLogins.{function}(...{arguments})");
        self.call_in(
            world.0.as_deref(),
            "Runtime.evaluate",
            json!({ "expression": expression, "contextId": world.1,
                "returnByValue": true, "silent": true, "timeout": 2000 }),
            move |answer| {
                then(answer.and_then(|mut answer| {
                    (answer.get("exceptionDetails").is_none())
                        .then(|| answer["result"]["value"].take())
                }));
            },
        );
    }

    fn agent_input(&self, on: bool, reply: SyncSender<LoginAnswer>) {
        let key = self.key;
        if on {
            self.end_agent_input();
            let delivery = {
                let mut logins = self.logins.borrow_mut();
                logins.deliveries += 1;
                logins.agent = Some(logins.deliveries);
                logins.deliveries
            };
            // Should the end never come.
            super::super::post_later(AGENT_INPUT_AT_MOST_MS, move || {
                if let Some(page) = get(key)
                    && page.logins.borrow().agent == Some(delivery)
                {
                    page.end_agent_input();
                }
            });
            return drop(reply.send(Ok(LoginReply::Done)));
        }
        let delivery = {
            let mut logins = self.logins.borrow_mut();
            logins.ending = Some(reply);
            logins.agent
        };
        // A page that shows a dialog handles nothing: what it sends off
        // after that is asked about.
        if delivery.is_none() || self.requests.borrow().shows_dialog() {
            return self.end_agent_input();
        }
        // The page handles this move after all the input sent before it, and
        // answers a script after it has told of what that input sent off.
        self.call(
            "Input.dispatchMouseEvent",
            self.still_pointer(),
            move |_| {
                let Some(page) = get(key) else { return };
                let worlds: Vec<(Session, i64)> = (page.logins.borrow().worlds.iter())
                    .map(|world| (world.session.clone(), world.context))
                    .collect();
                if worlds.is_empty() {
                    return page.end_agent_input();
                }
                let left = Rc::new(std::cell::Cell::new(worlds.len()));
                for (session, context) in worlds {
                    let left = Rc::clone(&left);
                    let params = json!({ "expression": "0", "contextId": context });
                    page.call_in(session.as_deref(), "Runtime.evaluate", params, move |_| {
                        left.set(left.get() - 1);
                        if left.get() == 0
                            && let Some(page) = get(key)
                            && page.logins.borrow().agent == delivery
                        {
                            page.end_agent_input();
                        }
                    });
                }
            },
        );
    }

    /// What the page sends off from now on is not the agent's.
    pub(super) fn end_agent_input(&self) {
        let ending = {
            let mut logins = self.logins.borrow_mut();
            logins.agent = None;
            logins.ending.take()
        };
        if let Some(reply) = ending {
            drop(reply.send(Ok(LoginReply::Done)));
        }
    }

    pub(in super::super) fn login(
        &self,
        navigation: u64,
        command: LoginCommand,
        reply: SyncSender<LoginAnswer>,
    ) {
        // Also after the input has made the page leave.
        if let LoginCommand::AgentInput { on } = command {
            return self.agent_input(on, reply);
        }
        if let Err(status) = self.current(navigation) {
            return drop(reply.send(Err(status)));
        }
        let refused = |code: &str| {
            Ok(LoginReply::Refused {
                code: code.to_owned(),
            })
        };
        if let LoginCommand::Resolve { at } = command {
            return self.resolve_login(at, reply);
        }
        let filled = move |answer: Option<Value>| {
            drop(reply.send(match answer {
                Some(answer) if answer["password"].is_boolean() => Ok(LoginReply::Filled {
                    password: answer["password"] == true,
                    fields: answer["fields"].as_u64().unwrap_or(1).min(255) as u8,
                }),
                Some(answer) => refused(answer["code"].as_str().unwrap_or_default()),
                None => Err(ProbeFrameStatus::Unavailable),
            }));
        };
        match command {
            LoginCommand::Fill {
                field,
                origin,
                username,
                password,
            } => {
                let held = (self.logins.borrow().fields.iter())
                    .find(|held| held.0 == field)
                    .cloned();
                let Some((_, session, context, number)) = held else {
                    return filled(Some(json!({ "code": "browser-login-target-changed" })));
                };
                self.in_world(
                    (&session, context),
                    "fill",
                    &json!([number, origin, username, password]),
                    filled,
                );
            }
            LoginCommand::Signup {
                at,
                origin,
                password,
            } => {
                let Some(world) = self.logins.borrow().root_of(&None).cloned() else {
                    return filled(None);
                };
                self.in_world(
                    (&world.session, world.context),
                    "signup",
                    &json!([at, origin, password]),
                    filled,
                );
            }
            LoginCommand::Resolve { .. } | LoginCommand::AgentInput { .. } => {}
        }
    }

    /// The sign-in field of the main document, or else of the one frame a
    /// person can see that has one.
    fn resolve_login(&self, at: Option<(u16, u16)>, reply: SyncSender<LoginAnswer>) {
        let worlds = {
            let logins = self.logins.borrow();
            let Some(top) = logins.root_of(&None).cloned() else {
                return drop(reply.send(Err(ProbeFrameStatus::Unavailable)));
            };
            let mut worlds = vec![top.clone()];
            if at.is_none() {
                worlds.extend(
                    (logins.worlds.iter())
                        .filter(|world| world.frame != top.frame)
                        .cloned(),
                );
            }
            worlds
        };
        let search = Rc::new(RefCell::new(Search {
            found: Vec::new(),
            waiting: worlds.len(),
            reply,
        }));
        for (order, world) in worlds.into_iter().enumerate() {
            let (search, key) = (Rc::clone(&search), self.key);
            self.in_world(
                (&world.session.clone(), world.context),
                "resolve",
                &json!([at]),
                move |answer| {
                    let field = answer.as_ref().and_then(|answer| answer["field"].as_u64());
                    let origin = answer
                        .as_ref()
                        .and_then(|answer| secure_login_origin(answer["origin"].as_str()?));
                    let (Some(page), Some(number), Some(origin)) = (get(key), field, origin) else {
                        return done(&search, None);
                    };
                    let id = (page.logins.borrow_mut()).field(world.session, world.context, number);
                    let found = Some((order, id, origin));
                    if order == 0 {
                        done(&search, found);
                    } else {
                        page.shown(world.frame, move |shown| {
                            done(&search, found.filter(|_| shown));
                        });
                    }
                },
            );
        }
    }
}

struct Search {
    /// The order of the world, the field and its origin.
    found: Vec<(usize, u64, String)>,
    waiting: usize,
    reply: SyncSender<LoginAnswer>,
}

fn done(search: &Shared<Search>, found: Option<(usize, u64, String)>) {
    let mut search = search.borrow_mut();
    search.found.extend(found);
    search.waiting -= 1;
    if search.waiting > 0 {
        return;
    }
    search.found.sort_unstable();
    let top = search.found.first().is_some_and(|found| found.0 == 0);
    let answer = match search.found.as_slice() {
        [] => LoginReply::Refused {
            code: "browser-login-field-not-found".into(),
        },
        [(_, field, origin), rest @ ..] if top || rest.is_empty() => LoginReply::Field {
            field: *field,
            origin: origin.clone(),
        },
        _ => LoginReply::Refused {
            code: "browser-login-ambiguous-frame".into(),
        },
    };
    let _ = search.reply.send(Ok(answer));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_that_lets_go_late_takes_nothing_from_the_one_with_the_keyboard() {
        let (outer, inner): (Session, Session) = (None, Some("frame".into()));
        let mut logins = Logins::default();
        logins.take_over(outer.clone(), 1);
        let asked = logins.take_over(inner.clone(), 2);
        logins.dismiss(&outer, 1);
        logins.forget(|of, context| of.is_none() && context == 1);
        assert_eq!(logins.revision, asked, "the offer is still being placed");
        logins.dismiss(&inner, 2);
        assert_ne!(logins.revision, asked);
    }
}
