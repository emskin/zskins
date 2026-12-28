//! Launcher tabs have stable metadata. Heavy sources can be populated once,
//! in the background, the first time the user selects their tab.

use std::sync::Arc;

use crate::source::{ActivateOutcome, Layout, Source, SourceMeta};
use crate::usage::UsageTracker;

pub type LoadedSource = (Box<dyn Source>, Option<Arc<UsageTracker>>);
type Loader = Box<dyn FnOnce() -> LoadedSource + Send>;

pub struct SourceEntry {
    pub source: Box<dyn Source>,
    loader: Option<Loader>,
    loading: bool,
}

impl SourceEntry {
    pub fn from_source(source: Box<dyn Source>) -> Self {
        Self {
            source,
            loader: None,
            loading: false,
        }
    }

    pub fn deferred(
        meta: SourceMeta,
        children: Vec<SourceMeta>,
        placeholder: &'static str,
        load: impl FnOnce() -> LoadedSource + Send + 'static,
    ) -> Self {
        Self {
            source: Box::new(Pending {
                meta,
                children,
                placeholder,
            }),
            loader: Some(Box::new(load)),
            loading: true,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn name(&self) -> &'static str {
        self.source.name()
    }

    pub fn icon(&self) -> &'static str {
        self.source.icon()
    }
}

/// Keep the switcher, shortcuts and search input usable during a load.
struct Pending {
    meta: SourceMeta,
    children: Vec<SourceMeta>,
    placeholder: &'static str,
}

impl Source for Pending {
    fn name(&self) -> &'static str {
        self.meta.name
    }
    fn icon(&self) -> &'static str {
        self.meta.icon
    }
    fn prefix(&self) -> Option<char> {
        self.meta.prefix
    }
    fn sub_sources(&self) -> Vec<SourceMeta> {
        self.children.clone()
    }
    fn placeholder(&self) -> &'static str {
        self.placeholder
    }
    fn empty_text(&self) -> &'static str {
        "Loading…"
    }
    fn layout(&self) -> Layout {
        Layout::ListAndPreview
    }
    fn filter(&self, _: &str) -> Vec<usize> {
        Vec::new()
    }
    fn render_item(&self, _: usize, _: bool, _: &ztheme::Theme) -> gpui::AnyElement {
        unreachable!("pending sources have no rows")
    }
    fn activate(&self, _: usize) -> ActivateOutcome {
        unreachable!("pending sources have no rows")
    }
}

/// Owns every registered source. The launcher borrows entries by index; the
/// order here is exactly the order shown in the switcher bar.
pub struct SourceRegistry {
    entries: Vec<SourceEntry>,
    /// Shared MRU/frecency store. The launcher writes to this on every
    /// successful activation; sources read from it via `Source::weight`.
    /// Optional so unit tests can construct a registry without wiring the DB.
    tracker: Option<Arc<UsageTracker>>,
}

impl SourceRegistry {
    pub fn new(entries: Vec<SourceEntry>) -> Self {
        Self {
            entries,
            tracker: None,
        }
    }

    pub fn with_tracker(mut self, tracker: Arc<UsageTracker>) -> Self {
        self.tracker = Some(tracker);
        self
    }

    pub fn tracker(&self) -> Option<&Arc<UsageTracker>> {
        self.tracker.as_ref()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Idiomatic companion to `len`; clippy flags `len`-without-`is_empty`.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[SourceEntry] {
        &self.entries
    }

    pub fn get(&self, ix: usize) -> &SourceEntry {
        &self.entries[ix]
    }

    pub fn take_loader(&mut self, ix: usize) -> Option<Loader> {
        self.entries[ix].loader.take()
    }

    pub fn install(&mut self, ix: usize, (source, tracker): LoadedSource) {
        if tracker.is_some() {
            self.tracker = tracker;
        }
        self.entries[ix] = SourceEntry::from_source(source);
    }

    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, SourceEntry> {
        self.entries.iter_mut()
    }

    /// Find the registry index for a CLI-given source name.
    pub fn position(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name() == name)
    }

    /// Comma-joined list of names — used when reporting an unknown source.
    pub fn names_joined(&self) -> String {
        self.entries
            .iter()
            .map(|e| e.name())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::ActivateOutcome;
    use gpui::AnyElement;

    struct StubSource(&'static str);
    impl Source for StubSource {
        fn name(&self) -> &'static str {
            self.0
        }
        fn icon(&self) -> &'static str {
            "x"
        }
        fn placeholder(&self) -> &'static str {
            ""
        }
        fn empty_text(&self) -> &'static str {
            ""
        }
        fn filter(&self, _: &str) -> Vec<usize> {
            Vec::new()
        }
        fn render_item(&self, _: usize, _: bool, _: &ztheme::Theme) -> AnyElement {
            unimplemented!()
        }
        fn activate(&self, _: usize) -> ActivateOutcome {
            ActivateOutcome::Quit
        }
    }

    fn entry(name: &'static str) -> SourceEntry {
        SourceEntry::from_source(Box::new(StubSource(name)))
    }

    #[test]
    fn position_finds_registered_name() {
        let r = SourceRegistry::new(vec![entry("apps"), entry("files")]);
        assert_eq!(r.position("files"), Some(1));
        assert_eq!(r.position("apps"), Some(0));
        assert_eq!(r.position("missing"), None);
    }

    #[test]
    fn names_joined_lists_in_order() {
        let r = SourceRegistry::new(vec![entry("apps"), entry("clipboard"), entry("files")]);
        assert_eq!(r.names_joined(), "apps, clipboard, files");
    }

    #[test]
    fn len_and_is_empty_match_entries() {
        let empty = SourceRegistry::new(vec![]);
        assert_eq!(empty.len(), 0);
        assert!(empty.is_empty());

        let r = SourceRegistry::new(vec![entry("a")]);
        assert_eq!(r.len(), 1);
        assert!(!r.is_empty());
    }

    #[test]
    fn registry_without_tracker_returns_none() {
        let r = SourceRegistry::new(vec![entry("a")]);
        assert!(r.tracker().is_none());
    }

    #[test]
    fn deferred_tab_keeps_metadata_and_loads_only_once() {
        let meta = SourceMeta {
            name: "later",
            icon: "x",
            prefix: None,
        };
        let pending = SourceEntry::deferred(meta, vec![], "Search", || {
            (Box::new(StubSource("later")), None)
        });
        let mut r = SourceRegistry::new(vec![entry("ready"), pending]);
        assert_eq!(r.position("later"), Some(1));
        assert!(r.take_loader(0).is_none());
        assert_eq!(r.get(1).source.placeholder(), "Search");
        let load = r.take_loader(1).unwrap();
        assert!(r.get(1).is_loading());
        assert!(r.take_loader(1).is_none());
        r.install(1, load());
        assert!(!r.get(1).is_loading());
        assert!(r.take_loader(1).is_none());
        assert_eq!(r.position("later"), Some(1));
    }

    #[test]
    fn registry_with_tracker_exposes_it() {
        // The launcher's activate path calls `registry.tracker().record(...)` —
        // this exercises the getter so that wiring doesn't silently break.
        let tracker = Arc::new(UsageTracker::open_in_memory().unwrap());
        let r = SourceRegistry::new(vec![entry("a")]).with_tracker(tracker.clone());
        let got = r.tracker().expect("tracker should round-trip");
        assert!(Arc::ptr_eq(got, &tracker));

        // And it's a live tracker: record → frecency_bonus reflects the write.
        got.record("apps", "x");
        assert!(got.frecency_bonus("apps", "x") > 0);
    }
}
