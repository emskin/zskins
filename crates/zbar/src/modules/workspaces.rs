use crate::backend::{WorkspaceBackend, WorkspaceEvent, WorkspaceId, WorkspaceState};
use crate::theme;
use gpui::{
    div, Context, Entity, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Render, Styled, Window,
};
use std::sync::Arc;
use ztheme::Theme;

/// Keep the compositor subscription alive across window destruction and
/// output reattachment. Each bar renders a filtered view of this snapshot.
pub struct WorkspaceFeed {
    state: WorkspaceState,
    backend: Option<Arc<dyn WorkspaceBackend>>,
}

impl WorkspaceFeed {
    pub fn new(backend: Option<Arc<dyn WorkspaceBackend>>, cx: &mut Context<Self>) -> Self {
        let Some(backend) = backend else {
            return Self {
                state: WorkspaceState::default(),
                backend: None,
            };
        };

        let (tx, rx) = async_channel::bounded::<WorkspaceEvent>(64);

        cx.spawn({
            let backend = backend.clone();
            async move |this, cx| {
                let _task = backend.run(tx, cx);
                while let Ok(ev) = rx.recv().await {
                    if this
                        .update(cx, |m, cx| {
                            m.apply(ev);
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
        })
        .detach();

        Self {
            state: WorkspaceState::default(),
            backend: Some(backend),
        }
    }

    fn apply(&mut self, ev: WorkspaceEvent) {
        match ev {
            WorkspaceEvent::Snapshot(s) => self.state = s,
            WorkspaceEvent::Focus(id) => {
                for ws in &mut self.state.workspaces {
                    ws.active = ws.id == id;
                }
                self.state.active = Some(id);
            }
            WorkspaceEvent::Disconnected => self.state = WorkspaceState::default(),
        }
    }

    fn activate_optimistic(&mut self, target: &WorkspaceId, output: Option<&str>) {
        for ws in &mut self.state.workspaces {
            if output.is_none() || ws.output.as_deref() == output {
                ws.active = ws.id == *target;
            }
        }
        self.state.active = Some(target.clone());
    }
}

pub struct WorkspacesModule {
    feed: Entity<WorkspaceFeed>,
    output_name: Option<String>,
}

impl WorkspacesModule {
    pub fn new(
        feed: Entity<WorkspaceFeed>,
        output_name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_global::<Theme>(|_, cx| cx.notify()).detach();
        cx.observe(&feed, |_, _, cx| cx.notify()).detach();
        Self { feed, output_name }
    }
}

impl Render for WorkspacesModule {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().flex().items_center().gap_1();
        let my_output = self.output_name.as_deref();
        let t = *cx.global::<Theme>();
        let feed = self.feed.read(cx);
        for ws in &feed.state.workspaces {
            // Filter to workspaces on this bar's output when known; fall back
            // to showing every workspace if either side is unknown.
            if let (Some(my), Some(ws_out)) = (my_output, ws.output.as_deref()) {
                if my != ws_out {
                    continue;
                }
            }
            let id = ws.id.clone();
            let output_for_click = ws.output.clone();
            let (bg, hover_bg, text_color, font_weight) = if ws.active {
                (
                    t.accent_soft,
                    theme::accent_dim_hover(&t),
                    t.accent,
                    gpui::FontWeight::SEMIBOLD,
                )
            } else if ws.urgent {
                (
                    t.surface,
                    t.surface_hover,
                    t.urgent,
                    gpui::FontWeight::MEDIUM,
                )
            } else {
                (
                    gpui::Hsla::transparent_black(),
                    t.surface_hover,
                    t.fg_dim,
                    gpui::FontWeight::NORMAL,
                )
            };
            let mut pill = div()
                .px(theme::PILL_PX)
                .py(theme::PILL_PY)
                .rounded_md()
                .bg(bg)
                .text_color(text_color)
                .font_weight(font_weight)
                .hover(move |s| s.bg(hover_bg))
                .cursor_pointer()
                .child(ws.name.clone());
            if let Some(backend) = feed.backend.as_ref() {
                let backend = backend.clone();
                let entity = self.feed.clone();
                pill = pill.on_mouse_down(MouseButton::Left, move |_e: &MouseDownEvent, _w, cx| {
                    tracing::debug!(
                        "workspace click: name={} output={:?}",
                        id.0,
                        output_for_click
                    );
                    entity.update(cx, |m, cx| {
                        m.activate_optimistic(&id, output_for_click.as_deref());
                        cx.notify();
                    });
                    backend.activate(&id, output_for_click.as_deref());
                });
            }
            row = row.child(pill);
        }
        row
    }
}
