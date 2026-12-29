//! "Connect to a computer" (Electron `ConnectComputerDialog`): every way to
//! reach another computer in one place. A code or link from its share dialog
//! pairs with it; one this device runs commands on is reached over SSH. The
//! codes are typed in the rows themselves (Electron `InlinePickerInput`).

use super::{
    WorkspacesView, bind_button_action,
    design::{
        self, ActiveCateTheme, Glyph,
        list_nav::{ListKey, ListNav},
        metrics::{ROW_HEIGHT, TEXT_MD, TEXT_XS},
        ui_px,
    },
    worker::Request,
    workspace_picker::list_hints,
};
use cate_transport::machine::SshTarget;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, Focusable, IntoElement, KeyDownEvent, ParentElement,
    Role, SharedString, Styled, Subscription, Window,
    base::{Button, Disableable},
    component::{
        ActiveTheme, Sizable,
        input::{Input, InputEvent, InputState},
    },
    div,
    prelude::*,
};
use zeroize::Zeroizing;

/// What the dialog starts with.
#[derive(Default)]
pub(super) struct ConnectRequest {
    /// A pairing link opened with the app, shown for the person to confirm.
    pub code: Option<Zeroizing<String>>,
    /// The computer to pair with again, as lists name it.
    pub computer: Option<String>,
}

/// Which row has its field open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Code,
    Ssh,
}

struct Form {
    field: Field,
    input: Entity<InputState>,
    /// Why the SSH command does not read.
    error: Option<String>,
    /// The code went to the worker, so why it failed shows here.
    submitted: bool,
    _enter: Subscription,
}

pub(super) struct ConnectComputer {
    computer: Option<String>,
    form: Option<Form>,
    nav: ListNav,
    focus: FocusHandle,
}

#[derive(Clone)]
enum Way {
    Code,
    Ssh,
    Found(SshTarget),
}

struct WayRow {
    way: Way,
    label: String,
    detail: &'static str,
}

impl WorkspacesView {
    /// Opens the dialog over what the window shows, in the next frame.
    pub(super) fn open_connect(&mut self, request: ConnectRequest, cx: &mut Context<Self>) {
        self.close_workspace_picker();
        self.connect_request = Some(request);
        cx.notify();
    }

    /// Makes the asked dialog, with the code field open when it was asked
    /// with a code or for a computer.
    pub(super) fn follow_connect_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.connect_request.take() else {
            return;
        };
        let focus = cx.focus_handle().tab_stop(true);
        window.focus(&focus, cx);
        let field = request.code.is_some() || request.computer.is_some();
        self.connect = Some(ConnectComputer {
            computer: request.computer,
            form: None,
            nav: ListNav::at(0),
            focus,
        });
        if field {
            let code = request.code.unwrap_or_default();
            self.open_field(Field::Code, &code, window, cx);
        }
    }

    fn open_field(
        &mut self,
        field: Field,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.connect.is_none() {
            return;
        }
        let value = value.to_owned();
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx).default_value(value);
            match field {
                Field::Ssh => state.placeholder("ssh user@example.com -p 22"),
                Field::Code => state
                    .placeholder("Pairing code or link")
                    .validate(|value, _| value.len() <= 256 && !value.contains(['\r', '\n', '\0'])),
            }
        });
        let enter = cx.subscribe(&input, move |view, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => view.submit_field(cx),
            // Why the last one failed says nothing about another code.
            InputEvent::Change => {
                if let Some(form) = view.connect_form_mut() {
                    form.error = None;
                    form.submitted = false;
                }
                cx.notify();
            }
            _ => {}
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        if let Some(connect) = &mut self.connect {
            connect.form = Some(Form {
                field,
                input,
                error: None,
                submitted: false,
                _enter: enter,
            });
        }
        cx.notify();
    }

    fn connect_form_mut(&mut self) -> Option<&mut Form> {
        self.connect.as_mut()?.form.as_mut()
    }

    /// Folds the field back to its row, which leaves the keyboard on the list.
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(connect) = &mut self.connect {
            connect.form = None;
            window.focus(&connect.focus, cx);
        }
        cx.notify();
    }

    /// Escape leaves an open field first, then the dialog.
    pub(super) fn escape_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connect_form_mut().is_some() {
            self.leave_field(window, cx);
        } else {
            self.connect = None;
            cx.notify();
        }
    }

    fn submit_field(&mut self, cx: &mut Context<Self>) {
        let trying = self.snapshot.pairing.trying;
        let Some(form) = self.connect_form_mut() else {
            return;
        };
        let value = Zeroizing::new(form.input.read(cx).unmask_value().to_string());
        if value.trim().is_empty() {
            return;
        }
        match form.field {
            Field::Code if !trying => {
                form.submitted = true;
                self.request(Request::PairComputer(value), cx);
            }
            Field::Code => {}
            Field::Ssh => match value.trim().parse::<SshTarget>() {
                Ok(target) => self.reach(target, cx),
                Err(error) => form.error = Some(format!("Check the SSH command. {error}")),
            },
        }
        cx.notify();
    }

    /// Reaches the computer and installs Cate there when it is missing; then
    /// its folders show.
    fn reach(&mut self, target: SshTarget, cx: &mut Context<Self>) {
        self.connect = None;
        self.request(Request::OpenMachineFolder(target), cx);
        cx.notify();
    }

    fn ways(&self) -> (Vec<WayRow>, usize) {
        let mut rows = vec![
            WayRow {
                way: Way::Code,
                label: "Code or link\u{2026}".into(),
                detail: "from Share on that computer",
            },
            WayRow {
                way: Way::Ssh,
                label: "SSH\u{2026}".into(),
                detail: "a computer you can sign in to",
            },
        ];
        let first_found = rows.len();
        let known = &self.snapshot.history.sidebar;
        rows.extend(
            self.snapshot
                .ssh_config_hosts
                .iter()
                .filter(|target| {
                    let key = target
                        .format_command()
                        .map(|command| format!("ssh:{command}"));
                    !(key.is_ok_and(|key| known.iter().any(|one| one.computer.key == key)))
                })
                .map(|target| WayRow {
                    way: Way::Found(target.clone()),
                    label: target.destination.clone(),
                    detail: "SSH config",
                }),
        );
        (rows, first_found)
    }

    fn way_enabled(&self, rows: &[WayRow]) -> Vec<bool> {
        let open = self
            .connect
            .as_ref()
            .and_then(|connect| Some(connect.form.as_ref()?.field));
        rows.iter()
            .map(|row| match row.way {
                Way::Code => open != Some(Field::Code),
                Way::Ssh => open != Some(Field::Ssh),
                Way::Found(_) => true,
            })
            .collect()
    }

    fn run_way(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) {
        match way {
            Way::Code => self.open_field(Field::Code, "", window, cx),
            Way::Ssh => self.open_field(Field::Ssh, "", window, cx),
            Way::Found(target) => self.reach(target, cx),
        }
    }

    /// The keyboard of the list; a field in it keeps its keys.
    fn connect_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (rows, _) = self.ways();
        let enabled = self.way_enabled(&rows);
        let Some(connect) = &mut self.connect else {
            return;
        };
        let typing = connect
            .form
            .as_ref()
            .is_some_and(|form| form.input.read(cx).focus_handle(cx).is_focused(window));
        if typing {
            return;
        }
        match connect.nav.key(&event.keystroke, &enabled) {
            Some(ListKey::Pick(index)) if !(event.is_held && event.keystroke.key == "enter") => {
                self.run_way(rows[index].way.clone(), window, cx)
            }
            Some(ListKey::Moved) => cx.notify(),
            Some(ListKey::Pick(_)) => {}
            Some(ListKey::Into(_) | ListKey::Back) | None => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn connect_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let connect = self.connect.as_ref()?;
        let (rows, first_found) = self.ways();
        let enabled = self.way_enabled(&rows);
        let typing = connect.form.is_some();
        let active = connect.nav.active.map(|active| active.min(rows.len() - 1));
        let mut list = div()
            .id("connect-computer-list")
            .track_focus(&connect.focus)
            .role(Role::List)
            .aria_label("Connect to a computer")
            .w_full()
            .max_h(gpui_kit::relative(0.54))
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for (index, row) in rows.into_iter().enumerate() {
            if index == first_found {
                list = list.child(
                    design::section_label("Found on this device", cx)
                        .id("connect-found")
                        .role(Role::Label)
                        .aria_label("Found on this device"),
                );
            }
            let form = connect.form.as_ref().filter(|form| match row.way {
                Way::Code => form.field == Field::Code,
                Way::Ssh => form.field == Field::Ssh,
                Way::Found(_) => false,
            });
            list = list.child(match form {
                Some(form) => self.connect_field(connect, form, cx),
                None => {
                    let digit = design::digit_of(index, &enabled).filter(|_| !typing);
                    self.way_row(row, index, active == Some(index), digit, cx)
                }
            });
        }
        Some(Self::list_dialog(
            "connect-computer",
            "Connect to a computer".into(),
            380.0,
            |view, _| view.connect = None,
            cx.listener(Self::connect_key),
            list.into_any_element(),
            list_hints(enabled.iter().filter(|on| **on).count(), !typing),
            cx,
        ))
    }

    fn way_row(
        &self,
        row: WayRow,
        index: usize,
        active: bool,
        digit: Option<usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let WayRow { way, label, detail } = row;
        Button::new(("connect-way", index))
            .focusable(false)
            .accessibility_label(label.clone())
            .justify_start()
            .flex_none()
            .w_full()
            .min_h(ui_px(ROW_HEIGHT + 4.0))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded(ui_px(design::metrics::RADIUS))
            .text_size(ui_px(TEXT_MD))
            .text_color(theme.text_primary)
            .cursor_pointer()
            .when(active, |row| row.bg(theme.hover).aria_active_descendant())
            .on_mouse_move(cx.listener(move |view, _, _, cx| {
                if let Some(connect) = &mut view.connect
                    && connect.nav.active != Some(index)
                {
                    connect.nav.active = Some(index);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |view, _, window, cx| {
                cx.stop_propagation();
                view.run_way(way.clone(), window, cx);
            }))
            .child(div().min_w_0().truncate().child(label))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(theme.text_muted)
                    .child(detail),
            )
            .child(div().flex_1())
            .children(digit.map(|digit| design::kbd(digit.to_string(), cx)))
            .into_any_element()
    }

    /// An open row: the field, its action and Cancel, with why it failed
    /// below.
    fn connect_field(
        &self,
        connect: &ConnectComputer,
        form: &Form,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.cate().app.clone();
        let busy = form.field == Field::Code && form.submitted && self.snapshot.pairing.trying;
        let empty = form.input.read(cx).unmask_value().trim().is_empty();
        let (id, glyph, label, action) = match form.field {
            Field::Ssh => ("ssh-command", Glyph::Server, "SSH command", "Connect"),
            Field::Code if busy => ("pairing-code", Glyph::Globe, "Pairing code", "Connecting"),
            Field::Code => ("pairing-code", Glyph::Globe, "Pairing code", "Connect"),
        };
        let error = form.error.clone().or_else(|| match form.field {
            Field::Code if form.submitted => {
                self.snapshot.pairing.failure.as_deref().map(str::to_owned)
            }
            _ => None,
        });
        let hint = (form.field == Field::Code)
            .then_some(connect.computer.as_ref())
            .flatten()
            .map(|computer| SharedString::from(format!("Code from {computer}")));
        div()
            .id(id)
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                let typing = view
                    .connect_form_mut()
                    .is_some_and(|form| form.input.read(cx).focus_handle(cx).is_focused(window));
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.leave_field(window, cx);
                } else if !typing {
                    // The buttons keep their own keys.
                    cx.stop_propagation();
                }
            }))
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .when_some(hint, |field, hint| {
                field.child(
                    div()
                        .id("pairing-code-hint")
                        .role(Role::Label)
                        .aria_label(hint.clone())
                        .px_2()
                        .text_size(ui_px(TEXT_XS))
                        .text_color(theme.text_muted)
                        .child(hint),
                )
            })
            .child(
                div()
                    .h(ui_px(ROW_HEIGHT + 4.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded(ui_px(6.0))
                    .bg(theme.surface[2])
                    .child(design::icon(if error.is_some() {
                        Glyph::CircleAlert
                    } else {
                        glyph
                    }))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&form.input)
                                .small()
                                .disabled(busy)
                                .aria_label(label),
                        ),
                    )
                    .child(bind_button_action(
                        design::icon_button(format!("{id}-submit"), Glyph::ArrowRight, action)
                            .xsmall()
                            .loading(busy)
                            .disabled(busy || empty),
                        cx,
                        |view, _, cx| view.submit_field(cx),
                    ))
                    .child(bind_button_action(
                        design::icon_button(format!("{id}-cancel"), Glyph::Close, "Cancel")
                            .xsmall()
                            .disabled(busy),
                        cx,
                        |view, window, cx| view.leave_field(window, cx),
                    )),
            )
            .children(error.map(|error| {
                div()
                    .id(format!("{id}-error"))
                    .role(Role::Alert)
                    .aria_label(SharedString::from(error.clone()))
                    .px_2()
                    .text_size(ui_px(TEXT_XS))
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .into_any_element()
    }
}
