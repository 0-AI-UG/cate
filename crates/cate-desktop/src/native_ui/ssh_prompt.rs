use super::{
    WorkspacesView, bind_button_action,
    design::{
        self, ActiveCateTheme,
        metrics::{DIALOG_TOP, RADIUS_DIALOG, TEXT_MD, TEXT_TITLE},
    },
    worker::Snapshot,
};
use crate::native_ui::design::ui_px;
use cate_desktop::{SshAskpass, SshAskpassClient, SshPromptKind};
use cate_transport::machine::SshTarget;
use gpui_kit::{
    AnyElement, Context, Entity, Role, Window,
    component::{
        button::ButtonVariants,
        input::{Input, InputContentType, InputEvent, InputState},
    },
    div,
    prelude::*,
    relative,
};
use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
    time::Instant,
};

pub(super) struct Prompt {
    host: String,
    text: String,
    kind: SshPromptKind,
    pending: Mutex<Option<oneshot::Sender<Option<String>>>>,
}

impl Prompt {
    pub fn cancel(&self) {
        self.answer(None);
    }

    fn answer(&self, answer: Option<String>) {
        if let Some(pending) = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = pending.send(answer);
        }
    }
}

pub(super) struct Scope {
    client: SshAskpassClient,
    stop: oneshot::Sender<()>,
    owner: JoinHandle<io::Result<()>>,
    /// The windows that reached the computer, the latest last.
    windows: Windows,
}

type Windows = watch::Sender<Vec<watch::Sender<Snapshot>>>;

/// `latest` shows the computer's prompts from now on, an open one too.
fn show_in(windows: &Windows, latest: watch::Sender<Snapshot>) {
    windows.send_modify(|windows| {
        windows.retain(|window| !window.is_closed() && !window.same_channel(&latest));
        windows.push(latest);
    });
}

/// The window that shows an open prompt, taken off it on drop.
struct Shown {
    prompt: Arc<Prompt>,
    window: Option<watch::Sender<Snapshot>>,
}

impl Shown {
    fn move_to(&mut self, next: Option<watch::Sender<Snapshot>>) {
        if let (Some(at), Some(next)) = (&self.window, &next)
            && at.same_channel(next)
        {
            return;
        }
        if let Some(at) = self.window.take() {
            at.send_if_modified(|snapshot| {
                snapshot
                    .ssh_prompt
                    .take_if(|shown| Arc::ptr_eq(shown, &self.prompt))
                    .is_some()
            });
        }
        if let Some(next) = &next {
            next.send_modify(|snapshot| snapshot.ssh_prompt = Some(self.prompt.clone()));
        }
        self.window = next;
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.move_to(None);
    }
}

/// Shows `prompt` in the latest window still open until it is answered; none
/// once no window is left to answer it.
async fn ask(
    windows: &Windows,
    prompt: Arc<Prompt>,
    mut answer: oneshot::Receiver<Option<String>>,
) -> Option<String> {
    let mut changed = windows.subscribe();
    let mut shown = Shown {
        prompt,
        window: None,
    };
    loop {
        let latest = changed
            .borrow_and_update()
            .iter()
            .rfind(|window| !window.is_closed())
            .cloned();
        shown.move_to(latest);
        let window = shown.window.clone()?;
        tokio::select! {
            biased;
            answer = &mut answer => return answer.ok().flatten(),
            _ = changed.changed() => {}
            _ = window.closed() => {}
        }
    }
}

/// One scope per computer, shared by every window and workspace that uses
/// it, so its password is asked once. It closes with its last user.
#[derive(Clone)]
pub(super) struct Prompts {
    root: PathBuf,
    open: Arc<Mutex<BTreeMap<String, Weak<Scope>>>>,
}

impl From<PathBuf> for Prompts {
    fn from(root: PathBuf) -> Self {
        Self {
            root,
            open: Arc::default(),
        }
    }
}

impl Prompts {
    pub fn scope(
        &self,
        helper: PathBuf,
        launcher: PathBuf,
        target: SshTarget,
        updates: watch::Sender<Snapshot>,
    ) -> io::Result<Arc<Scope>> {
        let computer = target.format_command()?;
        let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(scope) = open.get(&computer).and_then(Weak::upgrade) {
            show_in(&scope.windows, updates);
            return Ok(scope);
        }
        let scope = Arc::new(Scope::bind(&self.root, helper, launcher, target, updates)?);
        open.retain(|_, scope| scope.strong_count() > 0);
        open.insert(computer, Arc::downgrade(&scope));
        Ok(scope)
    }
}

/// Gives up one use of a scope; the last one closes the SSH connection.
pub(super) async fn release(scope: Arc<Scope>) {
    if let Some(scope) = Arc::into_inner(scope)
        && let Err(error) = scope.close().await
    {
        eprintln!("Closing the SSH prompt scope: {error}");
    }
}

struct SocketDirectory(PathBuf);

impl SocketDirectory {
    fn create(root: &Path) -> io::Result<Self> {
        let mut random = [0; 8];
        cate_foundation::fill_random(&mut random)?;
        let directory = root.join(format!("cate-ssh-{:016x}", u64::from_le_bytes(random)));
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
        Ok(Self(directory))
    }
}

impl Drop for SocketDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Scope {
    pub fn bind(
        root: &Path,
        helper: PathBuf,
        launcher: PathBuf,
        target: SshTarget,
        updates: watch::Sender<Snapshot>,
    ) -> io::Result<Self> {
        let directory = SocketDirectory::create(root)?;
        let host = target.destination.clone();
        let port = SshAskpass::bind(directory.0.join("prompt"), helper, target)?;
        let client = port.client();
        let (stop, mut closing) = oneshot::channel();
        let windows = watch::Sender::new(vec![updates]);
        let asked_in = windows.clone();
        let owner = tokio::spawn(async move {
            loop {
                let mut prompt = tokio::select! {
                    biased;
                    _ = &mut closing => break,
                    prompt = port.accept(Instant::now() + Duration::from_secs(120)) => {
                        match prompt {
                            Ok(prompt) => prompt,
                            Err(_) => continue,
                        }
                    }
                };
                let (pending, answer) = oneshot::channel();
                let displayed = Arc::new(Prompt {
                    host: host.clone(),
                    text: prompt
                        .text()
                        .chars()
                        .filter(|c| !c.is_control() || *c == '\n')
                        .collect(),
                    kind: prompt.kind(),
                    pending: Mutex::new(Some(pending)),
                });
                let response = tokio::select! {
                    biased;
                    _ = &mut closing => break,
                    _ = prompt.withdrawn() => None,
                    response = ask(&asked_in, displayed, answer) => response,
                };
                if let Some(response) = response {
                    let _ = prompt
                        .answer(&response, Instant::now() + Duration::from_secs(2))
                        .await;
                }
            }
            let result = port
                .close(&launcher, Instant::now() + Duration::from_secs(2))
                .await;
            drop(directory);
            result
        });
        Ok(Self {
            client,
            stop,
            owner,
            windows,
        })
    }

    pub fn client(&self) -> SshAskpassClient {
        self.client.clone()
    }

    pub async fn close(self) -> io::Result<()> {
        drop(self.stop);
        self.owner.await.map_err(io::Error::other)?
    }
}

pub(super) type PromptInput = (Arc<Prompt>, Entity<InputState>);

pub(super) fn render(
    prompt: Arc<Prompt>,
    input: &mut Option<PromptInput>,
    window: &mut Window,
    cx: &mut Context<WorkspacesView>,
) -> AnyElement {
    let input = if prompt.kind == SshPromptKind::Input {
        if !input
            .as_ref()
            .is_some_and(|(previous, _)| Arc::ptr_eq(previous, &prompt))
        {
            let state = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .validate(|value, _| value.len() <= 1023 && !value.contains(['\r', '\n', '\0']))
            });
            // Enter answers, like the button (legacy form submit).
            let answered = prompt.clone();
            cx.subscribe(&state, move |_, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    answered.answer(Some(state.read(cx).unmask_value().to_string()));
                }
            })
            .detach();
            let field = state.downgrade();
            window.on_next_frame(move |window, cx| {
                let _ = field.update(cx, |state, cx| state.focus(window, cx));
            });
            *input = Some((prompt.clone(), state));
        }
        input.as_ref().map(|(_, state)| state.clone())
    } else {
        *input = None;
        None
    };
    let label = match prompt.kind {
        SshPromptKind::Input => "Submit SSH Response",
        SshPromptKind::Confirm => "Confirm SSH Request",
        SshPromptKind::Notice => "Continue SSH Connection",
    };
    let action_input = input.clone();
    let action_prompt = prompt.clone();
    let theme = cx.cate().app.clone();
    // Legacy `MachinePromptDialog`: a 400px card at the dialog line, ssh's
    // own words, the answer, then Cancel and the action at the end.
    let card = div()
        .id("ssh-prompt-dialog")
        .role(Role::Dialog)
        .aria_label("SSH Authentication")
        .w(ui_px(400.0))
        .max_w(relative(0.92))
        .flex()
        .flex_col()
        .rounded(ui_px(RADIUS_DIALOG))
        .border(crate::native_ui::design::HAIRLINE)
        .border_color(design::dialog_border())
        .bg(theme.surface[1])
        .shadow(design::modal_shadow())
        .overflow_hidden()
        .child(
            div()
                .px_4()
                .pt_3()
                .pb_1()
                .flex()
                .items_center()
                .gap_2()
                .text_size(ui_px(TEXT_TITLE))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme.text_primary)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child("SSH Authentication"),
                ),
        )
        .child(
            div()
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_3()
                .text_size(ui_px(TEXT_MD))
                .text_color(theme.text_secondary)
                .child(
                    div()
                        .text_color(theme.text_muted)
                        .truncate()
                        .child(prompt.host.clone()),
                )
                .child(
                    div()
                        .id("ssh-prompt-text")
                        .role(Role::Label)
                        .aria_value(prompt.text.clone())
                        .max_h(ui_px(240.0))
                        .overflow_y_scroll()
                        .child(prompt.text.clone()),
                )
                .when_some(input, |view, input| {
                    view.child(
                        Input::new(&input)
                            .content_type(InputContentType::Password)
                            .aria_label("SSH response"),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(bind_button_action(
                            design::button("cancel-ssh-prompt", "Cancel SSH Connection").ghost(),
                            cx,
                            move |view, _, cx| {
                                view.request(
                                    super::Request::CancelSshPrompt(Arc::clone(&prompt)),
                                    cx,
                                );
                            },
                        ))
                        .child(bind_button_action(
                            design::primary_button("answer-ssh-prompt", label),
                            cx,
                            move |_, _, cx| {
                                let answer = action_input.as_ref().map_or_else(
                                    || {
                                        if action_prompt.kind == SshPromptKind::Confirm {
                                            "yes".into()
                                        } else {
                                            String::new()
                                        }
                                    },
                                    |input| input.read(cx).unmask_value().to_string(),
                                );
                                action_prompt.answer(Some(answer));
                            },
                        )),
                ),
        );
    div()
        .id("ssh-prompt")
        .absolute()
        .inset_0()
        .occlude()
        .bg(design::backdrop())
        .flex()
        .flex_col()
        .items_center()
        .text_color(theme.text_primary)
        .text_size(ui_px(TEXT_MD))
        .child(div().flex_none().h(relative(DIALOG_TOP)))
        .child(design::dialog("ssh-prompt-dialog", card))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_open_prompt_is_in_one_window_that_can_answer_it() {
        let (first, first_shows) = watch::channel(Snapshot::starting());
        let (second, second_shows) = watch::channel(Snapshot::starting());
        let windows = watch::Sender::new(vec![first]);
        let (pending, answer) = oneshot::channel();
        let prompt = Arc::new(Prompt {
            host: "box".into(),
            text: "Password:".into(),
            kind: SshPromptKind::Input,
            pending: Mutex::new(Some(pending)),
        });
        let asked = ask(&windows, prompt, answer);
        tokio::pin!(asked);
        let mut step = async || {
            tokio::select! {
                biased;
                response = &mut asked => Some(response),
                _ = tokio::task::yield_now() => None,
            }
        };
        let shows = |window: &watch::Receiver<Snapshot>| window.borrow().ssh_prompt.is_some();

        assert!(step().await.is_none());
        assert!(shows(&first_shows));
        show_in(&windows, second);
        assert!(step().await.is_none());
        assert!(!shows(&first_shows) && shows(&second_shows));
        drop(second_shows);
        assert!(step().await.is_none());
        assert!(shows(&first_shows));
        drop(first_shows);
        assert_eq!(step().await, Some(None));
    }
}
