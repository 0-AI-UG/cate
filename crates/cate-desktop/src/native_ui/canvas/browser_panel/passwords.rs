//! The Browser's Passwords tab. Rows show origins and usernames; a password
//! is typed or imported here and never shown.

use super::WorkspaceCanvas;
use crate::native_ui::{
    chrome_import::{self, Chrome, Rows},
    design,
    saved_passwords::{SavedPasswordsIntent, SavedPasswordsScreen, failure_text},
    worker::Request,
};
use cate_client::{SavedLogins, SavedPasswordsNews};
use cate_desktop::DesktopWorkspace;
use cate_protocol::browser_password_rpc::{LoginDraft, SavedLogin, secure_login_origin};
use gpui_kit::{
    AnyElement, Context, Entity, IntoElement, PathPromptOptions, PromptLevel, Role, Window,
    base::Disableable,
    component::{
        Sizable,
        button::Button,
        input::{Input, InputState},
    },
    div,
    prelude::*,
};
use tokio::sync::mpsc::Sender;

const LOADING: &str = "Loading saved passwords…";
const UNAVAILABLE: &str = "Saved passwords are unavailable: this computer keeps no password store.";
const READ_ERROR: &str = "Could not read saved passwords.";
const EMPTY: &str = "No saved passwords.";

fn news_text(news: SavedPasswordsNews, exported: bool) -> String {
    match news {
        SavedPasswordsNews::Saved => "Password saved.".into(),
        SavedPasswordsNews::Updated => "Saved password updated.".into(),
        SavedPasswordsNews::Cleared => "Saved passwords removed.".into(),
        SavedPasswordsNews::Imported { imported, .. } => format!(
            "Imported {imported} password{}.{}",
            if imported == 1 { "" } else { "s" },
            if exported {
                " Delete the plaintext export file when you no longer need it."
            } else {
                ""
            }
        ),
    }
}

/// What the person types into and what this view alone knows.
#[derive(Default)]
pub(in crate::native_ui) struct PasswordsForm {
    fields: Option<Fields>,
    /// Why something could not be done here.
    complaint: Option<&'static str>,
}

struct Fields {
    website: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    replaces: Option<SavedLogin>,
}

const WEBSITE: &str = "https://example.com";

/// Where the logins of an import come from.
enum Source {
    Profile(String),
    ExportFile,
}

impl WorkspaceCanvas {
    fn passwords_intent(&self, intent: SavedPasswordsIntent) {
        let _ = self.requests.try_send(Request::SavedPasswords {
            folder: self.folder.clone(),
            intent,
        });
    }

    fn open_password_form(
        &mut self,
        replaces: Option<SavedLogin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (website, username) = replaces
            .as_ref()
            .map(|login| (login.origin.clone(), login.username.clone()))
            .unwrap_or_default();
        let website = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(WEBSITE)
                .default_value(website)
        });
        let username = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Username")
                .default_value(username)
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });
        let form = &mut self.browser_chrome.password_form;
        form.complaint = None;
        form.fields = Some(Fields {
            website,
            username,
            password,
            replaces,
        });
        cx.notify();
    }

    fn save_password_form(&mut self, cx: &mut Context<Self>) {
        let Some(fields) = &self.browser_chrome.password_form.fields else {
            return;
        };
        let origin = secure_login_origin(fields.website.read(cx).value().trim());
        let password = fields.password.read(cx).unmask_value().to_string();
        let username = fields.username.read(cx).value().to_string();
        let replaces = fields.replaces.clone();
        let form = &mut self.browser_chrome.password_form;
        match origin {
            None => form.complaint = Some("Enter the https address of the website."),
            Some(_) if password.is_empty() => form.complaint = Some("Enter the password."),
            Some(origin) => {
                *form = PasswordsForm::default();
                let draft = LoginDraft {
                    origin,
                    username,
                    password,
                    username_element: String::new(),
                    password_element: String::new(),
                };
                self.passwords_intent(SavedPasswordsIntent::Save(draft, replaces));
            }
        }
        cx.notify();
    }

    fn delete_all_passwords(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            PromptLevel::Warning,
            "Remove all passwords saved in this workspace?",
            None,
            &["Remove all", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                let _ = view.update(cx, |view, _| {
                    view.passwords_intent(SavedPasswordsIntent::DeleteAll);
                });
            }
        })
        .detach();
    }

    /// Reads Chrome's logins beside the window: the Keychain asks the person
    /// in its own dialog, which may take as long as they like.
    fn import_passwords(&mut self, source: Source, cx: &mut Context<Self>) {
        self.browser_chrome.password_form.complaint = None;
        let exported = matches!(source, Source::ExportFile);
        let file = exported.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Import".into()),
            })
        });
        cx.spawn(async move |view, cx| {
            let rows: Result<Rows, &'static str> = match (source, file) {
                (Source::Profile(directory), _) => {
                    cx.background_executor()
                        .spawn(async move {
                            Chrome::here()
                                .ok_or("Password import failed.")?
                                .read(&directory)
                        })
                        .await
                }
                (Source::ExportFile, Some(file)) => {
                    let Ok(Ok(Some(paths))) = file.await else {
                        return;
                    };
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    cx.background_executor()
                        .spawn(async move { chrome_import::read_csv(&path) })
                        .await
                }
                (Source::ExportFile, None) => return,
            };
            let _ = view.update(cx, |view, cx| {
                match rows {
                    Ok(rows) => view.passwords_intent(SavedPasswordsIntent::Import(
                        rows.logins,
                        rows.skipped,
                        exported,
                    )),
                    Err(why) => view.browser_chrome.password_form.complaint = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn action(
    id: impl Into<gpui_kit::ElementId>,
    label: &'static str,
    disabled: bool,
    requests: &Sender<Request>,
    folder: &DesktopWorkspace,
    intent: SavedPasswordsIntent,
) -> Button {
    let (requests, folder) = (requests.clone(), folder.clone());
    Button::new(id)
        .small()
        .label(label)
        .disabled(disabled)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = requests.try_send(Request::SavedPasswords {
                folder: folder.clone(),
                intent: intent.clone(),
            });
        })
}

/// The Passwords tab inside a Browser panel.
pub(super) fn render(
    screen: &SavedPasswordsScreen,
    form: &PasswordsForm,
    requests: &Sender<Request>,
    folder: &DesktopWorkspace,
    cx: &Context<WorkspaceCanvas>,
) -> AnyElement {
    let page = div()
        .id("browser-passwords")
        .role(Role::Group)
        .aria_label("Passwords")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_4()
        .flex()
        .flex_col()
        .gap_2();
    let logins = match &screen.logins {
        SavedLogins::Loading => {
            return page
                .child(div().text_sm().child(LOADING))
                .into_any_element();
        }
        SavedLogins::Unavailable => {
            return page
                .child(div().text_sm().child(UNAVAILABLE))
                .into_any_element();
        }
        SavedLogins::Failed(_) => {
            return page
                .child(div().text_sm().child(READ_ERROR))
                .child(action(
                    "saved-passwords-retry",
                    "Retry",
                    screen.busy,
                    requests,
                    folder,
                    SavedPasswordsIntent::Refresh,
                ))
                .into_any_element();
        }
        SavedLogins::Ready(logins) => logins,
    };
    let button = |id: gpui_kit::ElementId, label: String| {
        Button::new(id).small().label(label).disabled(screen.busy)
    };
    let row = || div().flex().flex_wrap().items_center().gap_2();
    let tools = if screen.here {
        row()
            .child(
                button("saved-password-add".into(), "Add password".into()).on_click(cx.listener(
                    |view, _, window, cx| {
                        cx.stop_propagation();
                        view.open_password_form(None, window, cx);
                    },
                )),
            )
            .children(screen.profiles.iter().enumerate().map(|(index, profile)| {
                let directory = profile.directory.clone();
                button(
                    ("saved-password-import", index).into(),
                    format!("Import from Chrome ({})", profile.name),
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.import_passwords(Source::Profile(directory.clone()), cx);
                }))
            }))
            .child(
                button(
                    "saved-password-import-file".into(),
                    "Choose Chrome export…".into(),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    cx.stop_propagation();
                    view.import_passwords(Source::ExportFile, cx);
                })),
            )
    } else {
        row().child(
            div()
                .text_sm()
                .child("Passwords are added on the computer this workspace is on."),
        )
    };
    let tools = tools.when(!logins.is_empty(), |tools| {
        tools.child(
            button("saved-password-delete-all".into(), "Delete all".into()).on_click(cx.listener(
                |view, _, window, cx| {
                    cx.stop_propagation();
                    view.delete_all_passwords(window, cx);
                },
            )),
        )
    });
    let message = form
        .complaint
        .map(str::to_owned)
        .or_else(|| {
            screen
                .failure
                .as_ref()
                .map(|failure| failure_text(failure).into())
        })
        .or_else(|| screen.news.map(|news| news_text(news, screen.exported)));
    let fields = form.fields.as_ref().map(|fields| {
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .id(label)
                .role(Role::Group)
                .aria_label(label)
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().child(label))
                .child(Input::new(input).small())
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(field("Website", &fields.website))
            .child(field("Username", &fields.username))
            .child(field("Password", &fields.password))
            .child(
                row()
                    .child(
                        button("saved-password-save".into(), "Save".into()).on_click(cx.listener(
                            |view, _, _, cx| {
                                cx.stop_propagation();
                                view.save_password_form(cx);
                            },
                        )),
                    )
                    .child(
                        button("saved-password-cancel".into(), "Cancel".into()).on_click(
                            cx.listener(|view, _, _, cx| {
                                cx.stop_propagation();
                                view.browser_chrome.password_form = PasswordsForm::default();
                                cx.notify();
                            }),
                        ),
                    ),
            )
    });
    let page = page
        .child(tools)
        .when_some(message, |page, message| {
            page.child(
                div()
                    .id("saved-passwords-message")
                    .role(Role::Label)
                    .aria_label(gpui_kit::SharedString::from(message.clone()))
                    .text_sm()
                    .child(message),
            )
        })
        .children(fields)
        .when(logins.is_empty(), |page| {
            page.child(
                div()
                    .id("saved-passwords-empty")
                    .role(Role::Label)
                    .aria_label(EMPTY)
                    .text_sm()
                    .child(EMPTY),
            )
        });
    let rows = logins.iter().enumerate().map(|(index, login)| {
        let edited = login.clone();
        let controls = row()
            .when(screen.here, |controls| {
                controls.child(
                    button(("saved-password-edit", index).into(), "Edit".into()).on_click(
                        cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.open_password_form(Some(edited.clone()), window, cx);
                        }),
                    ),
                )
            })
            .child(action(
                ("saved-password-delete", index),
                "Delete",
                screen.busy,
                requests,
                folder,
                SavedPasswordsIntent::Delete(login.clone()),
            ));
        let name = format!("Saved login {} {}", login.username, login.origin);
        div()
            .id(("saved-password-row", index))
            .role(Role::Group)
            .aria_label(gpui_kit::SharedString::from(name))
            .child(design::setting_row(
                login.origin.clone(),
                Some(login.username.clone().into()),
                controls,
                cx,
            ))
    });
    let never = screen.never.iter().enumerate().map(|(index, origin)| {
        let name = format!("Never saved {origin}");
        div()
            .id(("saved-password-never", index))
            .role(Role::Group)
            .aria_label(gpui_kit::SharedString::from(name))
            .child(design::setting_row(
                origin.clone(),
                Some("Never saved".into()),
                action(
                    ("saved-password-allow", index),
                    "Ask again",
                    screen.busy,
                    requests,
                    folder,
                    SavedPasswordsIntent::Allow(origin.clone()),
                ),
                cx,
            ))
    });
    page.children(rows).children(never).into_any_element()
}
