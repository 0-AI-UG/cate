//! Mounts GPUI Kit controls in a private Cocoa window.

#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod native {
    use gpui_kit::{
        ActivationPolicy, AppContext as _, Bounds, Context, IntoElement, KeyBinding,
        ParentElement as _, Render, Styled as _, Window, WindowBounds, WindowOptions, actions,
        base::Root,
        component::{ElementExt as _, button::Button, tooltip::Tooltip},
        div, platform, point, px, size,
    };
    use serde_json::{Value, json};
    use std::{cell::Cell, rc::Rc, time::Duration};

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

    fn window_options() -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(55.0), px(125.0)),
                size(px(560.0), px(350.0)),
            ))),
            ..Default::default()
        }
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
            panic!("no such fixture mode: {mode}");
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
