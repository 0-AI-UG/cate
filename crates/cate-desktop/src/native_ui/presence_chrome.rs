use super::worker::{PresenceInput, PresenceScreen};
use cate_client::PresenceView;
use cate_model::PanelId;
use cate_protocol::presence_rpc::{Attention, MAX_VIEWED_PANELS};
use gpui_kit::{AnyElement, App, IntoElement, Role, component::ActiveTheme, div, prelude::*};
use std::collections::{BTreeMap, BTreeSet};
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

pub(super) fn render(screen: &PresenceScreen, cx: &App) -> Option<AnyElement> {
    if screen.collaborators.is_empty() {
        return None;
    }
    let mut devices = BTreeMap::new();
    for entry in &screen.collaborators {
        let device = devices
            .entry(entry.device.as_str())
            .or_insert((entry.name.as_str(), false));
        device.1 |= entry.attention == Attention::Active;
    }
    let theme = cx.theme();
    Some(
        div()
            .id("workspace-collaborators")
            .role(Role::Group)
            .aria_label("Collaborators")
            .flex()
            .flex_none()
            .gap_3()
            .px_4()
            .py_1()
            .overflow_x_scroll()
            .text_sm()
            .text_color(theme.muted_foreground)
            .children(devices.into_values().map(|(name, active)| {
                let label = if active {
                    name.to_owned()
                } else {
                    format!("{name} (away)")
                };
                div().flex_none().child(label)
            }))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
