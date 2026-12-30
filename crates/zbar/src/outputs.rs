//! Layer-shell surfaces belong to a specific Wayland output object. On
//! reconnect the connector name may be unchanged but the object is new.

use std::collections::{HashMap, HashSet};

use crate::backend::{ext_workspace, output_name_uuid, sway};
use gpui::{px, DisplayId, Global, Pixels, WindowId};
use uuid::Uuid;

/// Only copy plain display metadata across the GPUI thread boundary.
pub struct PendingDisplay {
    pub id: DisplayId,
    pub uuid: Option<Uuid>,
    pub width: Pixels,
}

pub enum OutputChange {
    Open {
        id: DisplayId,
        name: Option<String>,
        width: Pixels,
    },
    Gone(DisplayId),
}

pub fn query_changes(pending: Vec<PendingDisplay>) -> Vec<OutputChange> {
    resolve(
        pending,
        sway::query_output_widths(),
        ext_workspace::query_wayland_outputs,
    )
}

fn resolve(
    pending: Vec<PendingDisplay>,
    sway: Option<Vec<(String, f32)>>,
    wayland: impl FnOnce() -> Vec<(String, f32)>,
) -> Vec<OutputChange> {
    // Sway supplies logical widths including output rotation and scaling.
    // Its snapshot can race a hotplug. Cross-check missing names with a
    // fresh Wayland registry before permanently retiring a GPUI ID.
    let mut outputs = HashMap::new();
    let has_sway = sway.is_some();
    for (name, width) in sway.unwrap_or_default() {
        outputs.insert(output_name_uuid(&name), (name, width));
    }
    if pending
        .iter()
        .filter_map(|d| d.uuid)
        .any(|uuid| !outputs.contains_key(&uuid))
    {
        for (name, width) in wayland() {
            outputs
                .entry(output_name_uuid(&name))
                .or_insert((name, width));
        }
    }
    pending
        .into_iter()
        .map(|d| {
            let output = d.uuid.and_then(|uuid| outputs.get(&uuid));
            if has_sway && d.uuid.is_some() && output.is_none() {
                return OutputChange::Gone(d.id);
            }
            OutputChange::Open {
                id: d.id,
                name: output.map(|(name, _)| name.clone()),
                width: output
                    .filter(|(_, width)| *width > 0.)
                    .map(|(_, width)| px(*width))
                    .unwrap_or(d.width),
            }
        })
        .collect()
}

/// GPUI currently leaves removed wl_output objects in App::displays(). Keep
/// their IDs as tombstones after the compositor closes the corresponding bar.
/// Reusing one can send a popup or a new bar to a disconnected output.
#[derive(Default)]
pub struct BarWindows {
    seen: HashSet<DisplayId>,
    live: HashMap<WindowId, DisplayId>,
}

impl Global for BarWindows {}

impl BarWindows {
    pub fn needs_bar(&self, display: DisplayId) -> bool {
        !self.seen.contains(&display)
    }

    /// Disconnected between GPUI enumeration and the Sway IPC snapshot.
    pub fn retired(&mut self, display: DisplayId) {
        self.seen.insert(display);
    }

    pub fn opened(&mut self, display: DisplayId, window: WindowId) {
        self.seen.insert(display);
        self.live.insert(window, display);
    }

    pub fn closed(&mut self, window: WindowId) -> Option<DisplayId> {
        self.live.remove(&window)
    }

    pub fn display_for_window(&self, window: WindowId) -> Option<DisplayId> {
        self.live.get(&window).copied()
    }

    pub fn is_live(&self, id: DisplayId) -> bool {
        self.live_displays().any(|live| live == id)
    }

    pub fn live_displays(&self) -> impl Iterator<Item = DisplayId> + '_ {
        self.live.values().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(id: u32, name: &str) -> PendingDisplay {
        PendingDisplay {
            id: DisplayId::new(id),
            uuid: Some(output_name_uuid(name)),
            width: px(1280.),
        }
    }

    #[test]
    fn matched_sway_output_uses_logical_width_without_extra_probe() {
        let changes = resolve(
            vec![display(5, "DP-1")],
            Some(vec![("DP-1".into(), 960.)]),
            || panic!("unexpected probe"),
        );
        assert!(matches!(&changes[0], OutputChange::Open { width, .. } if *width == px(960.)));
    }

    #[test]
    fn transient_missing_sway_output_is_checked_against_wayland() {
        let changes = resolve(
            vec![display(5, "DP-1"), display(6, "HDMI-A-1")],
            Some(vec![]),
            || vec![("DP-1".into(), 1080.)],
        );
        assert!(
            matches!(&changes[0], OutputChange::Open { name: Some(name), width, .. } if name == "DP-1" && *width == px(1080.))
        );
        assert!(matches!(changes[1], OutputChange::Gone(_)));
    }

    #[test]
    fn unavailable_metadata_keeps_the_gpui_fallback() {
        let changes = resolve(vec![display(5, "DP-1")], None, Vec::new);
        assert!(
            matches!(&changes[0], OutputChange::Open { name: None, width, .. } if *width == px(1280.))
        );
    }

    #[test]
    fn output_lost_before_window_creation_is_not_retried() {
        let mut bars = BarWindows::default();
        let unplugged = DisplayId::new(7);
        bars.retired(unplugged);
        assert!(!bars.needs_bar(unplugged));
        assert!(bars.live_displays().next().is_none());
    }

    #[test]
    fn a_delayed_menu_response_cannot_target_a_replaced_bar() {
        let mut bars = BarWindows::default();
        let old = 1.into();
        let new = 2.into();
        bars.opened(DisplayId::new(6), old);
        bars.closed(old);
        bars.opened(DisplayId::new(27), new);
        assert_eq!(bars.display_for_window(old), None);
        assert_eq!(bars.display_for_window(new), Some(DisplayId::new(27)));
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
