mod bar;

use gpui::{
    layer_shell::*, point, px, App, AppContext, Bounds, Size, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions,
};
use gpui_platform::application;
use std::time::Duration;
use zbar::outputs::{query_changes, BarWindows, OutputChange, PendingDisplay};
use zbar::theme::BAR_HEIGHT;

use crate::bar::{Bar, SharedModules};

fn main() {
    // Must be set before any threads spawn.
    std::env::set_var("XKB_COMPOSE_DISABLE", "1");

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    // Sway can close every layer surface while the screens are asleep.
    application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(|cx: &mut App| {
            // Theme global must be installed before any module renders, otherwise
            // the first `cx.global::<Theme>()` call panics with "no global of type
            // Theme". Loading is fire-and-forget — failure paths inside `load`
            // fall back to mocha and log via tracing.
            cx.set_global::<ztheme::Theme>(ztheme::load());
            spawn_theme_watcher(cx);

            cx.bind_keys(zbar::modules::network_popup::key_bindings());
            cx.bind_keys(zbar::modules::tray_menu::key_bindings());
            cx.bind_keys(zbar::modules::settings::key_bindings());
            cx.bind_keys(zbar::modules::quicksettings::key_bindings());
            watch_outputs(cx);
        });
}

fn watch_outputs(cx: &mut App) {
    cx.set_global(BarWindows::default());
    zbar::popup_catcher::init(cx);
    cx.on_window_closed(|cx, window| {
        if let Some(id) = cx.global_mut::<BarWindows>().closed(window) {
            tracing::info!("zbar closed on {id:?}, waiting for output reconnection");
            zbar::popup_catcher::dismiss(cx);
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        let mut shared = None;
        // GPUI has no output-added callback. Check its in-memory list
        // only, and query compositor metadata only for new outputs.
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
        loop {
            let pending = cx.update(|cx| {
                let bars = cx.global::<BarWindows>();
                cx.displays()
                    .into_iter()
                    .filter(|d| bars.needs_bar(d.id()))
                    .map(|d| PendingDisplay {
                        id: d.id(),
                        uuid: d.uuid().ok(),
                        width: d.bounds().size.width,
                    })
                    .collect::<Vec<_>>()
            });
            if !pending.is_empty() {
                let changes = cx
                    .background_executor()
                    .spawn(async move { query_changes(pending) })
                    .await;
                cx.update(|cx| {
                    for change in changes {
                        match change {
                            OutputChange::Gone(id) => cx.global_mut::<BarWindows>().retired(id),
                            OutputChange::Open { id, name, width } => {
                                let modules = shared.get_or_insert_with(|| SharedModules::new(cx));
                                open_bar(cx, modules, id, name, width);
                            }
                        }
                    }
                });
            }
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
        }
    })
    .detach();
}

/// Wire `ztheme::watch` into GPUI's main loop. The watcher fires from a
/// background thread; we route every new theme through an async channel
/// and consume it in a `cx.spawn` task that owns an [`AsyncApp`], so the
/// final `cx.set_global` + `cx.refresh_windows` runs on GPUI's thread.
///
/// The [`ztheme::WatcherHandle`] is leaked deliberately — the bar runs
/// for the entire process lifetime and tearing the watcher down at exit
/// adds nothing that the OS doesn't already do for us.
fn spawn_theme_watcher(cx: &mut App) {
    let (tx, rx) = async_channel::bounded::<ztheme::Theme>(8);
    let handle = match ztheme::watch(move |theme| {
        // try_send drops the new theme if the channel is full — that's
        // fine, the next event will carry the latest state via load().
        let _ = tx.try_send(theme);
    }) {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(error = %e, "ztheme: watcher disabled");
            return;
        }
    };
    // Using a leaked Box keeps the handle alive without a struct field.
    Box::leak(Box::new(handle));

    cx.spawn(async move |cx| {
        while let Ok(theme) = rx.recv().await {
            // `cx.update` panics only if the app has been dropped — at that
            // point the foreground executor has stopped scheduling our task
            // anyway, so we never observe the panic in practice. Catching it
            // would require AnyhowAsyncContext glue that this single bounce
            // doesn't justify.
            cx.update(|cx| {
                cx.set_global::<ztheme::Theme>(theme);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

fn open_bar(
    cx: &mut App,
    shared: &SharedModules,
    display_id: gpui::DisplayId,
    output_name: Option<String>,
    width: gpui::Pixels,
) {
    tracing::info!("opening zbar on {display_id:?} width={width:?} output={output_name:?}");
    // Use the display's reported width so wgpu gets a valid initial surface.
    // Anchor::LEFT|RIGHT will still let the compositor adjust if needed.
    let result = cx.open_window(
        WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: Size::new(width, BAR_HEIGHT),
            })),
            display_id: Some(display_id),
            app_id: Some("zbar".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "zbar".to_string(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                exclusive_zone: Some(BAR_HEIGHT),
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            let brightness = shared.brightness.clone();
            let name = output_name.clone();
            verify_output(window, display_id, 4, move |cx| {
                if let Some(name) = name {
                    brightness.update(cx, |m, cx| m.bind_display(&name, display_id, cx));
                }
            });
            cx.new(|cx| Bar::new(shared, display_id, output_name, cx))
        },
    );
    match result {
        Ok(handle) => cx
            .global_mut::<BarWindows>()
            .opened(display_id, gpui::AnyWindowHandle::from(handle).window_id()),
        Err(e) => tracing::warn!("failed to open zbar window on display {display_id:?}: {e:#}"),
    }
}

/// A quick disconnect can leave a stale wl_output in GPUI before we even
/// open a bar. Sway may send that layer to a different output. Wait for
/// wl_surface.enter before accepting the mapping and binding the OSD.
fn verify_output(
    window: &gpui::Window,
    expected: gpui::DisplayId,
    retries: u8,
    on_match: impl FnOnce(&mut App) + 'static,
) {
    window.on_next_frame(move |window, cx| {
        // GPUI normally refreshes its cached display ID on resize only.
        window.bounds_changed(cx);
        match window.display(cx) {
            // Some compositors defer enter until the surface is visible.
            // Never force continuous redraws if no enter is delivered.
            None if retries > 0 => verify_output(window, expected, retries - 1, on_match),
            Some(d) if d.id() != expected => {
                tracing::info!("discarding stale {expected:?} mapped on {:?}", d.id());
                window.remove_window();
            }
            _ => on_match(cx),
        }
    });
}
