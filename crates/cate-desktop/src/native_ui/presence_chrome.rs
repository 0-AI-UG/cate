use super::design::{self, ActiveCateTheme, Glyph, Tip, Tipped, ui_px};
use super::{app_menu::RunCommand, palette::ShellCommand, worker::PresenceInput};
use cate_client::PresenceView;
use cate_model::PanelId;
use cate_protocol::{
    presence_rpc::{Attention, MAX_VIEWED_PANELS, PresenceEntry},
    runtime_rpc::DirectNetworkMode,
};
use gpui_kit::{
    AnyElement, App, ClickEvent, FontWeight, IntoElement, Role, SharedString, Window, div,
    prelude::*,
};
use std::collections::BTreeSet;
use tokio::sync::watch;

pub(super) fn observe_window(
    output: &watch::Sender<Option<PresenceInput>>,
    attachment: Option<u64>,
    active: bool,
    canvas_visible: bool,
) {
    let attention = if active {
        Attention::Active
    } else {
        Attention::Away
    };
    output.send_if_modified(|current| {
        let Some(attachment) = attachment else {
            return current.take().is_some();
        };
        if let Some(current) = current
            .as_mut()
            .filter(|current| current.attachment == attachment)
        {
            let changed = current.view.attention != attention
                || (!canvas_visible && !current.view.viewed.is_empty())
                || (!active && current.view.focused.is_some());
            current.view.attention = attention;
            if !canvas_visible {
                current.view.viewed.clear();
                current.view.focused = None;
            } else if !active {
                current.view.focused = None;
            }
            return changed;
        }
        *current = Some(PresenceInput {
            attachment,
            view: PresenceView {
                viewed: BTreeSet::new(),
                focused: None,
                attention,
            },
            interaction: 0,
        });
        true
    });
}

pub(super) fn interact(output: &watch::Sender<Option<PresenceInput>>) {
    output.send_if_modified(|current| {
        let Some(current) = current
            .as_mut()
            .filter(|current| current.view.attention == Attention::Active)
        else {
            return false;
        };
        let Some(next) = current.interaction.checked_add(1) else {
            return false;
        };
        current.interaction = next;
        true
    });
}

pub(super) fn observe_canvas(
    output: &watch::Sender<Option<PresenceInput>>,
    attachment: u64,
    panels: BTreeSet<PanelId>,
    focused: Option<PanelId>,
) {
    output.send_if_modified(|current| {
        let Some(current) = current
            .as_mut()
            .filter(|current| current.attachment == attachment)
        else {
            return false;
        };
        let focused =
            focused.filter(|id| current.view.attention == Attention::Active && panels.contains(id));
        let mut viewed: BTreeSet<_> = panels.into_iter().take(MAX_VIEWED_PANELS).collect();
        if let Some(id) = &focused
            && !viewed.contains(id)
        {
            viewed.pop_last();
            viewed.insert(id.clone());
        }
        if current.view.viewed == viewed && current.view.focused == focused {
            return false;
        }
        current.view.viewed = viewed;
        current.view.focused = focused;
        true
    });
}

/// Legacy `MAX_SHOWN`: more clients collapse into "+N".
const MAX_SHOWN: usize = 3;

/// Legacy `initials`: the first letters of a device name's first two words.
fn initials(name: &str) -> String {
    let letters: String = name
        .split(|c: char| c.is_whitespace() || matches!(c, '\'' | '’' | '-'))
        .filter(|word| !word.is_empty())
        .take(2)
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "?".to_owned()
    } else {
        letters
    }
}

/// A workspace row's one sharing spot (legacy `ShareSlot`), which opens Share.
/// It shows who else is here as one small avatar each, dimmed while away; else
/// that others can join; else a Share button.
pub(super) fn share_slot(
    index: usize,
    others: &[PresenceEntry],
    network: Option<DirectNetworkMode>,
    share: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.cate().app.clone();
    let slot = div()
        .id(("workspace-share-slot", index))
        .role(Role::Button)
        .flex_none()
        .flex()
        .items_center()
        .cursor_pointer()
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            share(event, window, cx)
        });
    if others.is_empty() {
        let shared = match network {
            Some(DirectNetworkMode::Connect) => Some((
                Glyph::Globe,
                "Shared: paired devices can join from anywhere",
            )),
            Some(DirectNetworkMode::Direct { .. }) => Some((
                Glyph::Wifi,
                "Shared: paired devices can join on this network",
            )),
            Some(DirectNetworkMode::Off) | None => None,
        };
        return if let Some((glyph, label)) = shared {
            slot.aria_label(label)
                .tip(label)
                .size(ui_px(20.0))
                .justify_center()
                .text_color(theme.text_primary)
                .opacity(0.9)
                .hover(|slot| slot.opacity(1.0))
                .child(design::icon(glyph).size(ui_px(13.0)))
        } else {
            let label = "Share this workspace";
            slot.aria_label(label)
                .tip(Tip::new(label).action(Box::new(RunCommand(ShellCommand::ShareWorkspace))))
                .h(ui_px(20.0))
                .gap(ui_px(4.0))
                .px(ui_px(4.0))
                .rounded(ui_px(4.0))
                .text_size(ui_px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .hover(|slot| slot.bg(theme.hover).text_color(theme.text_primary))
                .child(design::icon(Glyph::Share).size(ui_px(12.0)))
                .child("Share")
        }
        .into_any_element();
    }
    let label = format!(
        "Also here: {}",
        others
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let shown: Vec<_> = others
        .iter()
        .map(|entry| (entry.name.clone(), entry.attention == Attention::Active))
        .collect();
    slot.aria_label(SharedString::from(label.clone()))
        .tip(label)
        .children(avatars(&shown, cx))
        .into_any_element()
}

/// One small avatar per device with its initials, the inattentive ones dimmed.
fn avatars(devices: &[(String, bool)], cx: &App) -> Vec<AnyElement> {
    let theme = cx.cate().app.clone();
    let avatar = |text: String| {
        div()
            .size(ui_px(16.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(theme.border_subtle)
            .bg(theme.surface[3])
            .text_size(ui_px(8.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(text)
    };
    let extra = devices.len().saturating_sub(MAX_SHOWN);
    let mut shown: Vec<AnyElement> = devices
        .iter()
        .take(MAX_SHOWN)
        .enumerate()
        .map(|(index, (name, attentive))| {
            avatar(initials(name))
                .when(index > 0, |avatar| avatar.ml(ui_px(-4.0)))
                .text_color(theme.text_secondary)
                .when(!attentive, |avatar| avatar.opacity(0.6))
                .into_any_element()
        })
        .collect();
    if extra > 0 {
        shown.push(
            avatar(format!("+{extra}"))
                .ml(ui_px(-4.0))
                .text_color(theme.text_muted)
                .into_any_element(),
        );
    }
    shown
}

/// Devices that are somewhere, as avatars that say who under `words`.
pub(super) fn visitors(
    id: SharedString,
    words: &str,
    devices: &[(String, bool)],
    cx: &App,
) -> AnyElement {
    let names: Vec<_> = devices.iter().map(|(name, _)| name.as_str()).collect();
    let label = SharedString::from(format!("{words}: {}", names.join(", ")));
    div()
        .id(id)
        .role(Role::Image)
        .aria_label(label.clone())
        .flex_none()
        .flex()
        .items_center()
        .tip(label)
        .children(avatars(devices, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_take_the_first_letters_of_two_words() {
        assert_eq!(initials("Anna's MacBook Pro"), "AS");
        assert_eq!(initials("work-laptop"), "WL");
        assert_eq!(initials("iPad"), "I");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn native_presence_publishes_changes_once_and_retires_closed_windows() {
        let (output, mut observer) = watch::channel(None);
        let first = PanelId::new("first").unwrap();
        let second = PanelId::new("second").unwrap();
        let viewed = BTreeSet::from([first.clone(), second.clone()]);

        observe_window(&output, Some(1), true, true);
        assert!(observer.has_changed().unwrap());
        {
            let state = observer.borrow_and_update();
            let initial = state.as_ref().unwrap();
            assert!(initial.view.viewed.is_empty());
            assert!(initial.view.focused.is_none());
            assert_eq!(initial.view.attention, Attention::Active);
        }

        observe_canvas(&output, 1, viewed.clone(), Some(first.clone()));
        assert!(observer.has_changed().unwrap());
        {
            let state = observer.borrow_and_update();
            let active = state.as_ref().unwrap();
            assert_eq!(active.view.viewed, viewed);
            assert_eq!(active.view.focused.as_ref(), Some(&first));
        }
        observe_canvas(&output, 1, viewed.clone(), Some(first.clone()));
        observe_window(&output, Some(1), true, true);
        assert!(!observer.has_changed().unwrap());

        observe_window(&output, Some(1), false, true);
        assert!(observer.has_changed().unwrap());
        {
            let state = observer.borrow_and_update();
            let away = state.as_ref().unwrap();
            assert_eq!(away.view.attention, Attention::Away);
            assert_eq!(away.view.viewed, viewed);
            assert!(away.view.focused.is_none());
        }
        observe_canvas(&output, 1, viewed.clone(), Some(second.clone()));
        assert!(!observer.has_changed().unwrap());

        observe_window(&output, Some(2), true, true);
        assert!(observer.has_changed().unwrap());
        assert_eq!(observer.borrow_and_update().as_ref().unwrap().attachment, 2);
        observe_canvas(&output, 1, viewed.clone(), Some(first.clone()));
        assert!(!observer.has_changed().unwrap());
        observe_canvas(&output, 2, viewed.clone(), Some(first));
        assert!(observer.has_changed().unwrap());
        assert_eq!(
            observer.borrow_and_update().as_ref().unwrap().view.viewed,
            viewed
        );

        observe_window(&output, None, false, false);
        assert!(observer.has_changed().unwrap());
        assert!(observer.borrow_and_update().is_none());
        observe_canvas(&output, 2, BTreeSet::from([second.clone()]), Some(second));
        assert!(!observer.has_changed().unwrap());
    }

    #[test]
    fn presence_window_keeps_exact_focus_within_limit_and_retires_activity() {
        let (output, state) = watch::channel(None);
        let focused = PanelId::new("panel-last").unwrap();
        let panels = (0..MAX_VIEWED_PANELS)
            .map(|n| PanelId::new(format!("panel-{n:02}")).unwrap())
            .chain([focused.clone()])
            .collect();
        observe_window(&output, Some(1), true, true);
        observe_canvas(&output, 1, panels, Some(focused.clone()));
        interact(&output);
        {
            let state = state.borrow();
            let current = state.as_ref().unwrap();
            assert_eq!(current.view.viewed.len(), MAX_VIEWED_PANELS);
            assert!(current.view.viewed.contains(&focused));
            assert_eq!(current.view.focused, Some(focused.clone()));
            assert_eq!(current.interaction, 1);
        }
        observe_window(&output, Some(1), false, true);
        interact(&output);
        {
            let state = state.borrow();
            let current = state.as_ref().unwrap();
            assert_eq!(current.view.attention, Attention::Away);
            assert!(current.view.focused.is_none());
            assert_eq!(current.interaction, 1);
        }
        observe_window(&output, Some(2), true, false);
        observe_canvas(&output, 1, BTreeSet::from([focused.clone()]), Some(focused));
        let state = state.borrow();
        let current = state.as_ref().unwrap();
        assert_eq!(current.attachment, 2);
        assert!(current.view.viewed.is_empty());
        assert_eq!(current.interaction, 0);
    }
}
