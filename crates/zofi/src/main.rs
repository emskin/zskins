mod assets;
mod clipd;
mod fuzzy;
mod highlight;
mod input;
mod launcher;
mod registry;
mod source;
mod sources;
mod theme;
mod usage;

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use gpui::{
    layer_shell::*, App, AppContext, Bounds, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions,
};
use gpui_platform::application;

use crate::registry::{SourceEntry, SourceRegistry};
use crate::source::{Source, SourceMeta};
use crate::sources::{
    apps::AppsSource, clipboard::ClipboardSource, union::UnionSource, windows::WindowsSource,
};
use crate::usage::UsageTracker;

#[derive(Parser)]
#[command(name = "zofi", about = "rofi-style multi-source launcher", version)]
struct Cli {
    /// Source to open when no subcommand is given.
    source: Option<String>,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the clipboard daemon.
    Clipd,
    /// Bulk-import a clipman.json into the clipboard db.
    Import { path: PathBuf },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Some(Cmd::Clipd) => return clipd::run(),
        Some(Cmd::Import { path }) => return clipd::import(&path),
        None => {}
    }

    let registry = build_registry(cli.source.as_deref() == Some(ClipboardSource::META.name));

    let initial_ix = match cli.source.as_deref() {
        None => 0,
        Some(name) => registry.position(name).unwrap_or_else(|| {
            eprintln!(
                "zofi: unknown source `{name}` (available: {})",
                registry.names_joined()
            );
            std::process::exit(2);
        }),
    };

    application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            // Theme global must be installed before any module renders,
            // otherwise `cx.global::<Theme>()` panics. zofi has a short
            // lifetime so we don't bother with a watcher — the launcher
            // exits on activation/dismiss; live edits to the config only
            // take effect on the next invocation.
            cx.set_global::<ztheme::Theme>(ztheme::load());
            cx.bind_keys(launcher::key_bindings());

            cx.open_window(
                WindowOptions {
                    titlebar: None,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::maximized(None, cx))),
                    app_id: Some("zofi".to_string()),
                    window_background: WindowBackgroundAppearance::Transparent,
                    kind: WindowKind::LayerShell(LayerShellOptions {
                        namespace: "zofi".to_string(),
                        layer: Layer::Overlay,
                        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                        exclusive_zone: None,
                        keyboard_interactivity: KeyboardInteractivity::Exclusive,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| launcher::Launcher::new(registry, initial_ix, window, cx)),
            )
            .expect("failed to open zofi window: check compositor supports layer-shell");
        });
    Ok(())
}

const LAUNCH: SourceMeta = SourceMeta {
    name: "launch",
    icon: "◉",
    prefix: None,
};
const LAUNCH_PLACEHOLDER: &str = "Search windows and apps...";

fn build_registry(clipboard_first: bool) -> SourceRegistry {
    // Detect the available tabs once. Scanning apps, opening the usage DB
    // and capturing windows can all wait until a launch tab is selected.
    let client = zwindows::spawn();
    let clipboard = ClipboardSource::deferred();
    if clipboard_first {
        let (meta, children, placeholder) = if client.is_some() {
            (
                LAUNCH,
                vec![WindowsSource::META, AppsSource::META],
                LAUNCH_PLACEHOLDER,
            )
        } else {
            (AppsSource::META, vec![], AppsSource::PLACEHOLDER)
        };
        let launch = SourceEntry::deferred(meta, children, placeholder, move || {
            let (source, tracker) = load_launch(client);
            (source, Some(tracker))
        });
        SourceRegistry::new(vec![launch, clipboard])
    } else {
        // Normal launch needs a snapshot of focus before the overlay opens.
        let (launch, tracker) = load_launch(client);
        SourceRegistry::new(vec![SourceEntry::from_source(launch), clipboard]).with_tracker(tracker)
    }
}

fn load_launch(client: Option<zwindows::Client>) -> (Box<dyn Source>, Arc<UsageTracker>) {
    let t0 = std::time::Instant::now();
    let tracker = Arc::new(match UsageTracker::open() {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!("usage tracker unavailable, MRU disabled: {e}");
            UsageTracker::open_in_memory().expect("in-memory SQLite open should never fail")
        }
    });
    let apps = AppsSource::load(tracker.clone());
    let source: Box<dyn Source> = match client {
        Some(client) => {
            let resolver = sources::icon::build_window_icon_resolver(apps.entries());
            let windows =
                WindowsSource::with_resolver(client, resolver).with_tracker(tracker.clone());
            Box::new(
                UnionSource::new(vec![Box::new(windows), Box::new(apps)])
                    .with_name(LAUNCH.name)
                    .with_icon(LAUNCH.icon)
                    .with_placeholder(LAUNCH_PLACEHOLDER)
                    .with_empty_text("No matches"),
            )
        }
        None => Box::new(apps),
    };
    tracing::info!("launch source loaded in {:?}", t0.elapsed());
    (source, tracker)
}
