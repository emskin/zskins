use std::cell::RefCell;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui::{div, prelude::*, px, AnyElement, FontWeight, ImageFormat, SharedString};
use zofi_clipd::{
    db::Db,
    ipc::{self, Request, Response},
    model::{EntrySummary, Kind},
    paths, pidfile,
};

use crate::registry::SourceEntry;
use crate::source::{ActivateOutcome, Layout, Preview, Source, SourceMeta};
use crate::theme;

const LIST_LIMIT: usize = 500;
// The launcher's line limit alone can't protect layout from megabyte-long lines.
const TEXT_PREVIEW_BYTES: usize = 16 * 1024;

// Each selection owns its own result slot. An older read completing after a
// cursor move can only fill the old slot, never overwrite the new preview.
struct PreviewRequest {
    ix: usize,
    mime: String,
    result: OnceLock<Option<Preview>>,
}

pub struct ClipboardSource {
    entries: Arc<Vec<EntrySummary>>,
    previews: async_channel::Sender<Arc<PreviewRequest>>,
    current: RefCell<Option<Arc<PreviewRequest>>>,
    pulse: Option<async_channel::Receiver<()>>,
    daemon: Arc<OnceLock<Result<(), String>>>,
    load_failed: bool,
}

impl ClipboardSource {
    pub const META: SourceMeta = SourceMeta {
        name: "clipboard",
        icon: "▤",
        prefix: Some('\''),
    };
    const PLACEHOLDER: &str = "Search clipboard...";

    pub fn deferred() -> SourceEntry {
        // Preserve automatic history collection (and Ctrl+C from Windows)
        // even when the user never opens the clipboard tab.
        let (tx, rx) = async_channel::bounded(1);
        let daemon = Arc::new(OnceLock::new());
        let status = daemon.clone();
        let pulse = tx.clone();
        std::thread::spawn(move || {
            let _ = status.set(ensure_daemon());
            let _ = pulse.try_send(());
        });
        SourceEntry::deferred(Self::META, vec![], Self::PLACEHOLDER, move || {
            (Box::new(Self::load(daemon, tx, rx)), None)
        })
    }

    fn load(
        daemon: Arc<OnceLock<Result<(), String>>>,
        tx: async_channel::Sender<()>,
        rx: async_channel::Receiver<()>,
    ) -> Self {
        let start = Instant::now();
        let history = Self::load_history();
        let load_failed = history.is_err();
        let (db, entries) = history.unwrap_or_else(|e| {
            tracing::warn!("load clipboard history: {e:#}");
            (None, Vec::new())
        });
        tracing::info!(
            "clipboard: {} summaries in {:?}",
            entries.len(),
            start.elapsed()
        );
        let entries = Arc::new(entries);
        let (previews, requests) = async_channel::bounded::<Arc<PreviewRequest>>(1);
        if let Some(db) = db {
            let rows = entries.clone();
            std::thread::spawn(move || {
                while let Ok(request) = requests.recv_blocking() {
                    let preview = read_preview(&db, &rows[request.ix], &request.mime);
                    let _ = request.result.set(preview);
                    let _ = tx.try_send(());
                }
            });
        }
        Self {
            entries,
            previews,
            current: RefCell::new(None),
            pulse: Some(rx),
            daemon,
            load_failed,
        }
    }

    fn load_history() -> anyhow::Result<(Option<Db>, Vec<EntrySummary>)> {
        let path = paths::db_path()?;
        if !path.try_exists()? {
            return Ok((None, Vec::new()));
        }
        let db = Db::open_read_only(&path)?;
        let entries = db.list_summaries(LIST_LIMIT)?;
        Ok((Some(db), entries))
    }

    fn activate_inner(&self, ix: usize, mime: Option<String>) -> ActivateOutcome {
        let Some(entry) = self.entries.get(ix) else {
            return ActivateOutcome::Quit;
        };
        ActivateOutcome::Clipboard(Request::Activate {
            uuid: entry.uuid.clone(),
            mime,
        })
    }
}

impl Source for ClipboardSource {
    fn name(&self) -> &'static str {
        Self::META.name
    }

    fn icon(&self) -> &'static str {
        Self::META.icon
    }

    fn prefix(&self) -> Option<char> {
        Self::META.prefix
    }

    fn placeholder(&self) -> &'static str {
        Self::PLACEHOLDER
    }

    fn empty_text(&self) -> &'static str {
        if self.load_failed {
            "Could not load clipboard history"
        } else {
            "No clipboard entries"
        }
    }

    fn take_pulse(&mut self) -> Option<async_channel::Receiver<()>> {
        self.pulse.take()
    }

    fn filter(&self, query: &str) -> Vec<usize> {
        self.filter_scored(query)
            .into_iter()
            .map(|(i, _)| i)
            .collect()
    }

    fn filter_scored(&self, query: &str) -> Vec<(usize, i32)> {
        let keys: Vec<_> = self
            .entries
            .iter()
            .map(|e| e.preview.as_deref().unwrap_or_default())
            .collect();
        crate::fuzzy::match_indices(query, &keys)
    }

    fn render_item(&self, ix: usize, selected: bool, theme_global: &ztheme::Theme) -> AnyElement {
        let entry = &self.entries[ix];
        let label: SharedString = match entry.kind {
            Kind::Text => entry
                .preview
                .clone()
                .unwrap_or_else(|| "(empty)".to_string())
                .into(),
            Kind::Image => {
                let bytes = entry.image_bytes;
                format!("image · {} · {bytes} bytes", entry.primary_mime).into()
            }
        };
        let (badge_glyph, badge_fg, badge_bg): (&str, _, _) = match entry.kind {
            Kind::Text => (
                "¶",
                theme::kind_text_fg(theme_global),
                theme::kind_text_bg(theme_global),
            ),
            Kind::Image => (
                "◫",
                theme::kind_image_fg(theme_global),
                theme::kind_image_bg(theme_global),
            ),
        };

        div()
            .h_full()
            .px(theme::PAD_X)
            .flex()
            .items_center()
            .gap(theme::GAP)
            .child(
                div()
                    .flex_shrink_0()
                    .w(gpui::px(24.0))
                    .h(gpui::px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(gpui::px(4.0))
                    .bg(badge_bg)
                    .text_size(theme::FONT_SIZE)
                    .text_color(badge_fg)
                    .child(badge_glyph),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(theme::FONT_SIZE)
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if selected {
                        theme_global.fg_accent
                    } else {
                        theme_global.fg
                    })
                    .child(label),
            )
            .into_any_element()
    }

    fn activate(&self, ix: usize) -> ActivateOutcome {
        self.activate_inner(ix, None)
    }

    fn mimes(&self, ix: usize) -> Vec<String> {
        self.entries
            .get(ix)
            .map(|e| e.mimes.clone())
            .unwrap_or_default()
    }

    fn primary_mime(&self, ix: usize) -> Option<String> {
        self.entries.get(ix).map(|e| e.primary_mime.clone())
    }

    fn preview_for_mime(&self, ix: usize, mime: &str) -> Option<Preview> {
        let entry = self.entries.get(ix)?;
        let mut current = self.current.borrow_mut();
        if let Some(request) = current.as_ref().filter(|r| r.ix == ix && r.mime == mime) {
            if let Some(result) = request.result.get() {
                return result.clone();
            }
        } else {
            let request = Arc::new(PreviewRequest {
                ix,
                mime: mime.to_string(),
                result: OnceLock::new(),
            });
            // While one read is in flight, keep only the latest next selection.
            self.previews.force_send(request.clone()).ok()?;
            *current = Some(request);
        }
        let fallback = if mime == entry.primary_mime {
            entry.preview.clone()
        } else {
            None
        };
        Some(Preview::Text(fallback.unwrap_or_else(|| "Loading…".into())))
    }

    fn activate_with_mime(&self, ix: usize, mime: &str) -> ActivateOutcome {
        self.activate_inner(ix, Some(mime.to_string()))
    }

    fn layout(&self) -> Layout {
        Layout::ListAndPreview
    }

    fn banner(&self) -> Option<AnyElement> {
        match self.daemon.get() {
            Some(Err(detail)) => Some(daemon_warning(detail).into_any_element()),
            _ => None,
        }
    }

    fn preview(&self, ix: usize) -> Option<Preview> {
        self.preview_for_mime(ix, &self.entries.get(ix)?.primary_mime)
    }
}

fn read_preview(db: &Db, entry: &EntrySummary, mime: &str) -> Option<Preview> {
    let format = image_format_from_mime(mime);
    if entry.kind == Kind::Image && format.is_none() {
        return Some(Preview::Text(format!("[unsupported image mime: {mime}]")));
    }
    // Read up to one extra code point to truncate UTF-8 cleanly.
    let limit = (entry.kind == Kind::Text).then_some(TEXT_PREVIEW_BYTES + 4);
    let bytes = match db.get_mime(&entry.uuid, Some(mime), limit) {
        Ok(row) => row?.content,
        Err(e) => {
            tracing::warn!("read clipboard preview: {e}");
            return None;
        }
    };
    Some(match entry.kind {
        Kind::Text => {
            let text = String::from_utf8_lossy(&bytes);
            let end = text.floor_char_boundary(TEXT_PREVIEW_BYTES);
            Preview::Text(if end < text.len() {
                format!("{}…", &text[..end])
            } else {
                text.into_owned()
            })
        }
        // Content-based IDs let GPUI reuse a decoded image on a return visit.
        Kind::Image => Preview::Image(Arc::new(gpui::Image::from_bytes(format?, bytes))),
    })
}

fn image_format_from_mime(mime: &str) -> Option<ImageFormat> {
    match mime.to_ascii_lowercase().as_str() {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" | "image/jpg" => Some(ImageFormat::Jpeg),
        _ => None,
    }
}

pub fn activate(request: Request) {
    // Fast confirmation can race the daemon's first socket bind.
    if !paths::sock_path().exists() {
        wait_for_daemon(&paths::pid_path(), Duration::from_millis(1500));
    }
    match ipc::send(&request) {
        Ok(Response::Ok) => {}
        Ok(Response::Error { message }) => tracing::error!("daemon refused activate: {message}"),
        Err(e) => tracing::error!("ipc activate: {e:#}"),
    }
}

fn ensure_daemon() -> Result<(), String> {
    let path = paths::pid_path();
    if !pidfile::probe(&path) {
        spawn_daemon().map_err(|e| e.to_string())?;
    }
    if wait_for_daemon(&path, Duration::from_millis(1500)) {
        Ok(())
    } else {
        Err("daemon did not become ready in 1.5s".into())
    }
}

fn spawn_daemon() -> std::io::Result<()> {
    let bin = std::env::current_exe()?;
    let mut cmd = Command::new(&bin);
    cmd.arg("clipd")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // setsid in the child so the daemon survives zofi exiting.
    unsafe {
        cmd.pre_exec(|| {
            nix::unistd::setsid()
                .map(|_| ())
                .map_err(std::io::Error::from)
        });
    }
    let child = cmd.spawn()?;
    tracing::info!("spawned `{} clipd` pid={}", bin.display(), child.id());
    Ok(())
}

fn wait_for_daemon(pid_path: &std::path::Path, deadline: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < deadline {
        if pidfile::probe(pid_path) && paths::sock_path().exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn daemon_warning(detail: &str) -> gpui::Div {
    div()
        .w_full()
        .px(theme::PAD_X)
        .py(px(6.0))
        .bg(gpui::rgb(0x3a_1a_1a))
        .text_size(theme::FONT_SIZE_SM)
        .text_color(gpui::rgb(0xff_8a_8a))
        .child(format!("⚠ zofi-clipd not running: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zofi_clipd::model::MimeContent;

    #[test]
    fn long_single_line_preview_stops_at_a_utf8_boundary_without_truncating_paste() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("history.db");
        let writer = Db::open(&path).unwrap();
        let text = format!("{}末尾", "x".repeat(TEXT_PREVIEW_BYTES - 1));
        let uuid = writer
            .record(Kind::Text, "text/plain", text.as_bytes(), Some("x…"), &[])
            .unwrap()
            .uuid();

        let db = Db::open_read_only(&path).unwrap();
        let row = db.list_summaries(1).unwrap().pop().unwrap();
        let Some(Preview::Text(preview)) = read_preview(&db, &row, "text/plain") else {
            panic!("expected text preview");
        };
        assert_eq!(preview, format!("{}…", "x".repeat(TEXT_PREVIEW_BYTES - 1)));
        assert_eq!(
            db.get_mime(&uuid, None, None).unwrap().unwrap().content,
            text.as_bytes()
        );
        assert!(db.touch(&uuid).is_err());
    }

    #[test]
    fn only_latest_preview_is_queued_and_stale_results_are_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let db = Db::open(&tmp.path().join("history.db")).unwrap();
        let uuid = db
            .record(
                Kind::Text,
                "text/plain",
                b"hello\nworld",
                Some("hello"),
                &[MimeContent {
                    mime: "text/html".into(),
                    content: b"<b>hello</b>".to_vec(),
                }],
            )
            .unwrap()
            .uuid();
        let (previews, requests) = async_channel::bounded(1);
        let source = ClipboardSource {
            entries: Arc::new(db.list_summaries(LIST_LIMIT).unwrap()),
            previews,
            current: RefCell::new(None),
            pulse: None,
            daemon: Arc::new(OnceLock::new()),
            load_failed: false,
        };

        assert_eq!(source.filter("hel"), [0]);
        assert_eq!(source.mimes(0), ["text/html", "text/plain"]);
        assert_eq!(source.primary_mime_index(0), Some(1));
        assert!(requests.is_empty());
        assert!(matches!(source.preview(0), Some(Preview::Text(s)) if s == "hello"));
        let old = requests.try_recv().unwrap();
        source.preview(0);
        assert!(
            requests.is_empty(),
            "repaint must reuse the in-flight request"
        );

        source.preview_for_mime(0, "text/html");
        source.preview(0);
        source.preview_for_mime(0, "text/html");
        let latest = requests.try_recv().unwrap();
        assert_eq!(latest.mime, "text/html");
        let _ = latest
            .result
            .set(read_preview(&db, &source.entries[0], &latest.mime));
        let _ = old.result.set(Some(Preview::Text("stale".to_string())));
        assert!(
            matches!(source.preview_for_mime(0, "text/html"), Some(Preview::Text(s)) if s == "<b>hello</b>")
        );
        assert!(matches!(
            source.activate_with_mime(0, "text/html"),
            ActivateOutcome::Clipboard(Request::Activate { uuid: id, mime: Some(m) })
                if id == uuid && m == "text/html"
        ));
        assert!(requests.is_empty());
    }
}
