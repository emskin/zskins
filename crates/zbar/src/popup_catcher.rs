//! Only one popup can own the transparent click surfaces at a time.
//! Keep the handles together so Escape, item selection, an outside click
//! and compositor-initiated closure all release exactly the same windows.

use crate::outputs::BarWindows;
use gpui::{
    div, layer_shell::*, prelude::*, AnyWindowHandle, App, Bounds, Context, Entity, EntityId,
    Global, MouseButton, Window, WindowBackgroundAppearance, WindowBounds, WindowId, WindowKind,
    WindowOptions,
};

#[derive(Default)]
struct PopupState {
    active: Option<Popup>,
}

impl PopupState {
    fn take_closed(&mut self, id: WindowId) -> Option<Popup> {
        if self.active.as_ref()?.window.window_id() != id {
            return None;
        }
        self.active.take()
    }
}

impl Global for PopupState {}

struct Popup {
    owner: EntityId,
    window: AnyWindowHandle,
    catchers: Vec<AnyWindowHandle>,
}

pub fn init(cx: &mut App) {
    cx.set_global(PopupState::default());
    cx.on_window_closed(|cx, id| {
        if let Some(popup) = cx.global_mut::<PopupState>().take_closed(id) {
            popup.close(cx);
        }
    })
    .detach();
}

fn current(cx: &App) -> Option<&Popup> {
    cx.global::<PopupState>().active.as_ref()
}

pub fn is_open<T: 'static>(cx: &Context<T>) -> bool {
    current(cx).is_some_and(|popup| popup.owner == cx.entity_id())
}

/// A hover-leave event from an old popup must not close its replacement.
pub fn dismiss_owned<T: 'static>(cx: &mut Context<T>) -> bool {
    let owned = is_open(cx);
    if owned {
        dismiss(cx);
    }
    owned
}

pub fn dismiss(cx: &mut App) {
    if let Some(popup) = cx.global_mut::<PopupState>().active.take() {
        popup.close(cx);
    }
}

impl Popup {
    fn close(self, cx: &mut App) {
        cx.notify(self.owner);
        // The triggering window may still be borrowed. Defer only the old
        // handles, never a lookup that might close a replacement popup.
        cx.defer(move |cx| {
            for handle in std::iter::once(self.window).chain(self.catchers) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        });
    }
}

fn open_catchers(cx: &mut App, namespace: &str) -> Vec<AnyWindowHandle> {
    let displays: Vec<_> = cx.global::<BarWindows>().live_displays().collect();
    let mut catchers = Vec::new();
    for id in displays {
        let options = WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds::maximized(Some(id), cx))),
            display_id: Some(id),
            app_id: Some(namespace.to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: namespace.to_string(),
                layer: Layer::Top,
                anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                // Leave the bar's exclusive zone clickable for switching menus.
                exclusive_zone: None,
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        match cx.open_window(options, |_, cx| cx.new(|_| PopupCatcher)) {
            Ok(handle) => catchers.push(AnyWindowHandle::from(handle)),
            Err(e) => tracing::warn!("failed to open {namespace} on {id:?}: {e}"),
        }
    }

    catchers
}

pub fn open<T: 'static, V: Render + 'static>(
    cx: &mut Context<T>,
    namespace: &str,
    options: WindowOptions,
    build: impl FnOnce(&mut App) -> Entity<V>,
) {
    dismiss(cx);
    let catchers = open_catchers(cx, namespace);
    match cx.open_window(options, |_, cx| build(cx)) {
        Ok(handle) => {
            let popup = Popup {
                owner: cx.entity_id(),
                window: handle.into(),
                catchers,
            };
            cx.global_mut::<PopupState>().active = Some(popup);
            cx.notify();
        }
        Err(e) => {
            tracing::warn!("failed to open popup for {namespace}: {e}");
            for handle in catchers {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
    }
}

struct PopupCatcher;

impl Render for PopupCatcher {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                let id = window.window_handle().window_id();
                if current(cx).is_some_and(|p| p.catchers.iter().any(|h| h.window_id() == id)) {
                    dismiss(cx);
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(id: u64) -> AnyWindowHandle {
        gpui::WindowHandle::<PopupCatcher>::new(id.into()).into()
    }

    #[test]
    fn closing_popup_releases_both_catchers_exactly_once() {
        let mut state = PopupState {
            active: Some(Popup {
                owner: 1.into(),
                window: handle(10),
                catchers: vec![handle(11), handle(12)],
            }),
        };
        // An older popup or an individual catcher can close first.
        assert!(state.take_closed(9.into()).is_none());
        assert!(state.take_closed(11.into()).is_none());
        let popup = state.take_closed(10.into()).unwrap();
        assert_eq!(popup.catchers.len(), 2);
        assert!(state.take_closed(10.into()).is_none());
        assert!(state.active.is_none());
    }
}
