//! Main-thread Cocoa harness for the shared native Spinner.

#[cfg(all(target_os = "macos", feature = "native-ui"))]
mod native {
    use gpui_kit::{
        ActivationPolicy, AppContext as _, AssetSource, Context, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, Role, SharedString,
        StatefulInteractiveElement as _, Styled as _, TitlebarOptions, Window, WindowBounds,
        WindowOptions,
        component::{Sizable as _, shimmer::ShimmerText, spinner::Spinner},
        div, platform, point, px, rgb, size,
    };
    use std::{
        borrow::Cow,
        cell::Cell,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    struct SpinnerAssets(Arc<AtomicBool>);

    impl AssetSource for SpinnerAssets {
        fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
            Ok((path == "icons/loader.svg").then(|| {
                self.0.store(true, Ordering::Relaxed);
                Cow::Borrowed(&include_bytes!("../../../assets/icons/lucide/loader.svg")[..])
            }))
        }

        fn list(&self, _path: &str) -> gpui_kit::Result<Vec<SharedString>> {
            Ok(vec!["icons/loader.svg".into()])
        }
    }

    struct LoadingSpinner(Rc<Cell<usize>>);

    impl Render for LoadingSpinner {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            Spinner::new()
                .with_size(px(20.0))
                .color(rgb(0x0080ff).into())
        }
    }

    struct ShimmerLabels;

    impl Render for ShimmerLabels {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(rgb(0x000000))
                .text_size(px(32.0))
                .text_color(rgb(0x909090))
                .px_6()
                .flex()
                .flex_col()
                .justify_around()
                .child(
                    div()
                        .id("tinted-label")
                        .role(Role::Label)
                        .aria_label("claude")
                        .child(
                            ShimmerText::new("claude")
                                .id("tinted")
                                .text_color(rgb(0xff0000))
                                .highlight_color(rgb(0xffffff)),
                        ),
                )
                .child(
                    div()
                        .id("default-label")
                        .role(Role::Label)
                        .aria_label("claude")
                        .child(ShimmerText::new("claude").id("default")),
                )
        }
    }

    pub fn run(shimmer: Option<bool>) {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(10));
            eprintln!("Spinner Cocoa fixture timed out");
            std::process::exit(1);
        });
        let icon_loaded = Arc::new(AtomicBool::new(false));
        platform::application()
            .with_assets(SpinnerAssets(icon_loaded.clone()))
            .run(move |cx| {
                cx.set_activation_policy(ActivationPolicy::Accessory);
                gpui_kit::init(cx);
                if let Some(reduce_motion) = shimmer {
                    cx.set_reduce_motion(reduce_motion);
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
                                point(px(40.0), px(120.0)),
                                size(px(260.0), px(210.0)),
                            ))),
                            titlebar: Some(TitlebarOptions {
                                title: Some("Cate Shimmer Fixture".into()),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                        |_, cx| cx.new(|_| ShimmerLabels),
                    )
                    .unwrap();
                    cx.activate(true);
                    let timer = cx.background_executor().timer(Duration::from_secs(8));
                    cx.spawn(async move |cx| {
                        timer.await;
                        cx.update(|cx| cx.quit());
                    })
                    .detach();
                    return;
                }
                cx.set_reduce_motion(false);
                let renders = Rc::new(Cell::new(0));
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
                            point(px(40.0), px(120.0)),
                            size(px(120.0), px(100.0)),
                        ))),
                        focus: false,
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| LoadingSpinner(renders.clone())),
                )
                .unwrap();
                let initial = renders.get();
                let executor = cx.background_executor().clone();
                cx.spawn(async move |cx| {
                    let period = Duration::from_millis(250);
                    executor.timer(period).await;
                    let animated = renders.get() - initial;
                    cx.update(|cx| cx.set_reduce_motion(true));
                    executor.timer(period).await;
                    let reduced_start = renders.get();
                    executor.timer(period).await;
                    let reduced = renders.get() - reduced_start;
                    cx.update(|cx| cx.set_reduce_motion(false));
                    executor.timer(period).await;
                    let resumed = renders.get() - reduced_start;
                    println!(
                        "{{\"iconLoaded\":{},\"initial\":{initial},\"animated\":{animated},\"reduced\":{reduced},\"resumed\":{resumed}}}",
                        icon_loaded.load(Ordering::Relaxed),
                    );
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
    }
}

fn main() {
    #[cfg(all(target_os = "macos", feature = "native-ui"))]
    native::run(match std::env::args().nth(1).as_deref() {
        Some("shimmer-steady") => Some(true),
        Some("shimmer-sweep") => Some(false),
        None => None,
        _ => panic!("unexpected loading effect"),
    });
    #[cfg(not(all(target_os = "macos", feature = "native-ui")))]
    panic!("the Spinner fixture requires macOS and native-ui");
}
