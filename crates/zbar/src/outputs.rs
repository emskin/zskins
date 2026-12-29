//! Layer-shell surfaces belong to a specific Wayland output object. On
//! reconnect the connector name may be unchanged but the object is new.

use std::collections::HashMap;

use gpui::{DisplayId, Global, WindowId};

/// GPUI currently leaves removed wl_output objects in App::displays(). Keep
/// their IDs as tombstones after the compositor closes the corresponding bar.
/// Reusing one can send a popup or a new bar to a disconnected output.
#[derive(Default)]
pub struct BarWindows {
    by_display: HashMap<DisplayId, Option<WindowId>>,
}

impl Global for BarWindows {}

impl BarWindows {
    pub fn needs_bar(&self, display: DisplayId) -> bool {
        !self.by_display.contains_key(&display)
    }

    /// Disconnected between GPUI enumeration and the Sway IPC snapshot.
    pub fn retired(&mut self, display: DisplayId) {
        self.by_display.insert(display, None);
    }

    pub fn opened(&mut self, display: DisplayId, window: WindowId) {
        self.by_display.insert(display, Some(window));
    }

    pub fn closed(&mut self, window: WindowId) -> Option<DisplayId> {
        let (display, slot) = self
            .by_display
            .iter_mut()
            .find(|(_, slot)| **slot == Some(window))?;
        *slot = None;
        Some(*display)
    }

    pub fn live_displays(&self) -> impl Iterator<Item = DisplayId> + '_ {
        self.by_display
            .iter()
            .filter_map(|(id, window)| window.map(|_| *id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_lost_before_window_creation_is_not_retried() {
        let mut bars = BarWindows::default();
        let unplugged = DisplayId::new(7);
        bars.retired(unplugged);
        assert!(!bars.needs_bar(unplugged));
        assert!(bars.live_displays().next().is_none());
    }

    #[test]
    fn closing_a_popup_does_not_retire_a_bar() {
        let mut bars = BarWindows::default();
        let screen = DisplayId::new(5);
        bars.opened(screen, 1.into());
        assert_eq!(bars.closed(2.into()), None);
        assert!(!bars.needs_bar(screen));
        assert_eq!(bars.live_displays().collect::<Vec<_>>(), [screen]);
    }

    #[test]
    fn reconnect_only_opens_the_new_output_even_when_old_ids_are_still_listed() {
        let mut bars = BarWindows::default();
        let [main, other, reconnected] = [5, 6, 24].map(DisplayId::new);
        bars.opened(main, 1.into());
        bars.opened(other, 2.into());
        assert_eq!(bars.closed(1.into()), Some(main));
        let added: Vec<_> = [main, other, reconnected]
            .into_iter()
            .filter(|id| bars.needs_bar(*id))
            .collect();
        assert_eq!(added, [reconnected]);
        assert_eq!(bars.live_displays().collect::<Vec<_>>(), [other]);

        bars.closed(2.into());
        assert!(bars.live_displays().next().is_none());
        bars.opened(reconnected, 3.into());
        assert!(!bars.needs_bar(reconnected));
        assert_eq!(bars.live_displays().collect::<Vec<_>>(), [reconnected]);
    }
}
