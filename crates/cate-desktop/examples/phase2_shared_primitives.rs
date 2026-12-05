//! Mounts the GPUI Kit tooltip positioner and dialog stack in a private Cocoa window.

#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod native {
    use gpui_kit::{
        ActivationPolicy, AppContext as _, Bounds, Context, Half as _, IntoElement, KeyBinding,
        KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _,
        PlatformInput, Render, Size, Styled as _, Window, WindowBounds, WindowOptions, actions,
        base::{Placement, ResolvedPosition, Root, TooltipPositioner},
        component::{ElementExt as _, WindowExt as _, button::Button, tooltip::Tooltip},
        div, platform, point, px, size,
    };
    use serde_json::{Value, json};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    type PositionSamples = Rc<RefCell<Vec<Option<ResolvedPosition>>>>;

    struct TooltipProbe(PositionSamples);

    impl Render for TooltipProbe {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let Size { width, height } = window.viewport_size();
            let variants = [
                (px(0.0), px(120.0), Placement::Top),
                (width - px(24.0), px(120.0), Placement::Top),
                (width.half(), px(0.0), Placement::Top),
                (width.half(), height - px(24.0), Placement::Bottom),
                (px(210.0), px(105.0), Placement::Right),
                (
                    if width > px(400.0) {
                        width - px(24.0)
                    } else {
                        px(0.0)
                    },
                    px(105.0),
                    Placement::Right,
                ),
            ];
            div()
                .size_full()
                .children(
                    variants
                        .into_iter()
                        .enumerate()
                        .map(|(index, (x, y, side))| {
                            let samples = self.0.clone();
                            TooltipPositioner::new(Bounds::new(
                                point(x, y),
                                size(px(24.0), px(24.0)),
                            ))
                            .placement(side)
                            .offset(px(if index < 4 { 4.0 } else { 6.0 }))
                            .into_element()
                            .on_position(move |position| {
                                samples.borrow_mut()[index] = Some(position)
                            })
                            .child(div().w(px(180.0)).h(px(28.0)).child("Tooltip"))
                        }),
                )
        }
    }

    struct Empty;

    actions!(shared_primitives, [OpenFixtureTerminal]);

    struct ShortcutTooltip {
        tooltip: gpui_kit::AnyView,
        width: Rc<Cell<f32>>,
    }

    impl Render for ShortcutTooltip {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let width = self.width.clone();
            div().size_full().flex().items_start().child(
                div()
                    .flex_none()
                    .child(self.tooltip.clone())
                    .on_prepaint(move |bounds, _, _| width.set(bounds.size.width.as_f32())),
            )
        }
    }

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child("Shared controls fixture")
        }
    }

    struct LoadingControl;

    impl Render for LoadingControl {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p_6().child(
                Button::new("working-save")
                    .label("Saving")
                    .loading(true)
                    .on_click(|_, _, _| panic!("the loading button accepted activation")),
            )
        }
    }

    struct ControlsAssets;

    impl gpui_kit::AssetSource for ControlsAssets {
        fn load(&self, path: &str) -> gpui_kit::Result<Option<std::borrow::Cow<'static, [u8]>>> {
            Ok(match path {
                "icons/loader.svg" => Some(
                    include_bytes!("../../../assets/icons/lucide/loader.svg")
                        .as_slice()
                        .into(),
                ),
                "icons/loader-circle.svg" => Some(
                    include_bytes!("../../../assets/icons/lucide/loader-circle.svg")
                        .as_slice()
                        .into(),
                ),
                _ => None,
            })
        }

        fn list(&self, _: &str) -> gpui_kit::Result<Vec<gpui_kit::SharedString>> {
            Ok(vec![
                "icons/loader.svg".into(),
                "icons/loader-circle.svg".into(),
            ])
        }
    }

    fn rect(position: ResolvedPosition) -> Value {
        let b = position.bounds;
        json!({
            "left": b.left().as_f32(), "top": b.top().as_f32(),
            "right": b.right().as_f32(), "bottom": b.bottom().as_f32(),
            "side": format!("{:?}", position.placement.unwrap()),
        })
    }

    fn window_options() -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(55.0), px(125.0)),
                size(px(560.0), px(350.0)),
            ))),
            ..Default::default()
        }
    }

    fn escape(window: &mut Window, cx: &mut gpui_kit::App) {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse("escape").unwrap(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
    }

    pub fn run(mode: String) {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(8));
            eprintln!("shared primitives fixture timed out");
            std::process::exit(1);
        });
        platform::application().with_assets(ControlsAssets).run(move |cx| {
            cx.set_activation_policy(ActivationPolicy::Accessory);
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            cx.activate(true);
            let executor = cx.background_executor().clone();
            let settle = Duration::from_millis(220);
            if mode == "bindings" {
                let width = Rc::new(Cell::new(0.0));
                cx.bind_keys([KeyBinding::new("cmd-t", OpenFixtureTerminal, None)]);
                cx.open_window(window_options(), |window, cx| {
                    let tooltip = Tooltip::new("Terminal").action(&OpenFixtureTerminal, None).build(window, cx);
                    cx.new(|_| ShortcutTooltip { tooltip, width: width.clone() })
                }).unwrap();
                cx.spawn(async move |cx| {
                    executor.timer(settle).await;
                    let initial = width.get();
                    cx.update(|cx| {
                        cx.clear_key_bindings();
                        cx.bind_keys([KeyBinding::new("alt-cmd-shift-backspace", OpenFixtureTerminal, None)]);
                    });
                    executor.timer(settle).await;
                    let changed = width.get();
                    cx.update(|cx| cx.clear_key_bindings());
                    executor.timer(settle).await;
                    print_and_quit(cx, json!({
                        "initialBindingWidth": initial, "changedBindingWidth": changed, "clearedBindingWidth": width.get()
                    }));
                }).detach();
                return;
            }
            if mode == "loading" {
                cx.open_window(window_options(), |window, cx| {
                    let control = cx.new(|_| LoadingControl);
                    cx.new(|cx| Root::new(control, window, cx))
                }).unwrap();
                let timer = executor.timer(Duration::from_secs(5));
                cx.spawn(async move |cx| {
                    timer.await;
                    cx.update(|cx| cx.quit());
                }).detach();
                return;
            }
            if mode == "geometry" {
                let samples = Rc::new(RefCell::new(vec![None; 6]));
                let window = cx.open_window(window_options(), |_, cx| {
                    cx.new(|_| TooltipProbe(samples.clone()))
                }).unwrap();
                cx.spawn(async move |cx| {
                    executor.timer(settle).await;
                    let before: Vec<_> = samples.borrow().iter().map(|sample| rect(sample.unwrap())).collect();
                    let original = window.update(cx, |_, window, _| {
                        let original = window.viewport_size();
                        window.resize(size(px(330.0), px(350.0)));
                        original
                    }).unwrap();
                    executor.timer(settle).await;
                    let resized = window.update(cx, |_, window, _| window.viewport_size()).unwrap();
                    let after: Vec<_> = samples.borrow().iter().map(|sample| rect(sample.unwrap())).collect();
                    print_and_quit(cx, json!({
                        "before": before, "after": after,
                        "originalWidth": original.width.as_f32(), "originalHeight": original.height.as_f32(),
                        "resizedWidth": resized.width.as_f32(), "resizedHeight": resized.height.as_f32(),
                    }));
                }).detach();
                return;
            }

            let window = cx.open_window(window_options(), |window, cx| {
                let empty = cx.new(|_| Empty);
                cx.new(|cx| Root::new(empty, window, cx))
            }).unwrap();
            let canceled = Rc::new(RefCell::new(Vec::new()));
            let backdrop = Rc::new(Cell::new(false));
            cx.spawn(async move |cx| {
                let first = canceled.clone();
                let second = canceled.clone();
                let (parent_focus, child_focus) = cx.update_window(window.into(), |_, window, cx| {
                    window.open_dialog(cx, move |dialog, _, _| {
                        let first = first.clone();
                        dialog.title("Parent").child("Parent contents")
                            .on_cancel(move |_, _, _| { first.borrow_mut().push("parent"); true })
                    });
                    let parent_focus = window.focused(cx).expect("parent dialog focus");
                    window.open_dialog(cx, move |dialog, _, _| {
                        let second = second.clone();
                        dialog.title("Child").child(Button::new("child-action").label("Child action"))
                            .on_cancel(move |_, _, _| { second.borrow_mut().push("child"); true })
                    });
                    (parent_focus, window.focused(cx).expect("child dialog focus"))
                }).unwrap();
                executor.timer(settle).await;
                let child_owned_focus = cx.update_window(window.into(), |_, window, cx| {
                    let owns = child_focus != parent_focus && child_focus.contains_focused(window, cx);
                    escape(window, cx);
                    owns
                }).unwrap();
                executor.timer(settle).await;
                let after_first = canceled.borrow().clone();
                let (parent_remained, parent_recovered_focus) = cx.update_window(window.into(), |_, window, cx| {
                    let parent_remained = window.has_active_dialog(cx);
                    let parent_recovered_focus = parent_focus.contains_focused(window, cx);
                    escape(window, cx);
                    (parent_remained, parent_recovered_focus)
                }).unwrap();
                executor.timer(settle).await;
                let after_second = canceled.borrow().clone();
                let dismissed_on_escape = cx.update_window(window.into(), |_, window, cx| {
                    let dismissed = !window.has_active_dialog(cx);
                    let backdrop = backdrop.clone();
                    window.open_dialog(cx, move |dialog, _, _| {
                        let backdrop = backdrop.clone();
                        dialog.title("Outside").child("Outside dismissal fixture")
                            .on_cancel(move |_, _, _| { backdrop.set(true); true })
                    });
                    dismissed
                }).unwrap();
                executor.timer(settle).await;
                cx.update_window(window.into(), |_, window, cx| {
                    let position = point(px(12.0), window.viewport_size().height - px(20.0));
                    window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left, position, click_count: 1, ..Default::default()
                    }), cx);
                    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left, position, click_count: 1, ..Default::default()
                    }), cx);
                }).unwrap();
                executor.timer(settle).await;
                let dismissed_on_outside = cx.update_window(window.into(), |_, window, cx| !window.has_active_dialog(cx)).unwrap();
                print_and_quit(cx, json!({
                    "afterFirst": after_first, "parentRemained": parent_remained,
                    "childOwnedFocus": child_owned_focus, "parentRecoveredFocus": parent_recovered_focus,
                    "afterSecond": after_second, "dismissedOnEscape": dismissed_on_escape,
                    "dismissedOnOutside": dismissed_on_outside, "outsideCancel": backdrop.get(),
                }));
            }).detach();
        });
    }

    fn print_and_quit(cx: &gpui_kit::AsyncApp, evidence: Value) {
        println!("{evidence}");
        cx.update(|cx| cx.quit());
    }
}

fn main() {
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    native::run(std::env::args().nth(1).expect("inject a fixture mode"));
    #[cfg(not(all(target_os = "macos", feature = "native-ui")))]
    panic!("shared primitives fixture requires macOS and native-ui");
}
