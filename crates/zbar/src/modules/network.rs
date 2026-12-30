use crate::modules::network_popup::NetworkPopup;
use crate::net_info::{self, format_rate_short, IfaceSnapshot, NetEvent};
use crate::theme;
use gpui::{
    div, layer_shell::*, point, px, AppContext, Bounds, Context, DisplayId, Entity,
    InteractiveElement, IntoElement, ParentElement, Render, Size, StatefulInteractiveElement,
    Styled, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use std::collections::HashMap;
use ztheme::Theme;

/// One netlink worker feeds all bars and their detail popups.
#[derive(Default)]
pub struct NetworkFeed {
    interfaces: Vec<IfaceSnapshot>,
    rates: HashMap<u32, (f64, f64)>,
}

impl NetworkFeed {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::bounded::<NetEvent>(8);
        net_info::spawn_netlink_worker(tx);

        cx.spawn(async move |this, cx| {
            while let Ok(evt) = rx.recv().await {
                if this
                    .update(cx, |m, cx| match evt {
                        NetEvent::Snapshot(v) => {
                            if m.interfaces != v {
                                m.interfaces = v;
                                cx.notify();
                            }
                        }
                        NetEvent::Rates(r) => {
                            if m.rates != r {
                                m.rates = r;
                                cx.notify();
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        Self::default()
    }

    pub(super) fn rates_for(&self, index: u32) -> (f64, f64) {
        self.rates.get(&index).copied().unwrap_or_default()
    }

    pub fn interfaces(&self) -> &[IfaceSnapshot] {
        &self.interfaces
    }
}

pub struct NetworkModule {
    display_id: DisplayId,
    feed: Entity<NetworkFeed>,
}

impl NetworkModule {
    pub fn new(display_id: DisplayId, feed: Entity<NetworkFeed>, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<Theme>(|_, cx| cx.notify()).detach();
        cx.observe(&feed, |_, _, cx| cx.notify()).detach();
        Self { display_id, feed }
    }

    fn open_popup(&mut self, cx: &mut Context<Self>) {
        if crate::popup_catcher::is_open(cx) {
            return;
        }
        let opts = WindowOptions {
            titlebar: None,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: Size::new(px(420.), px(260.)),
            })),
            display_id: Some(self.display_id),
            app_id: Some("zbar-netinfo".to_string()),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "zbar-netinfo".to_string(),
                // Overlay so the popup body sits above the catchers (Top).
                layer: Layer::Overlay,
                anchor: Anchor::TOP | Anchor::RIGHT,
                margin: Some((px(0.), px(8.), px(0.), px(0.))),
                keyboard_interactivity: KeyboardInteractivity::OnDemand,
                exclusive_zone: None,
                ..Default::default()
            }),
            ..Default::default()
        };

        crate::popup_catcher::open(cx, "zbar-netinfo-catcher", opts, |cx| {
            cx.new(|cx| NetworkPopup::new(self.feed.clone(), cx))
        });
    }
}

fn physical_label(iface: &IfaceSnapshot) -> &str {
    if iface.is_wireless {
        iface
            .wifi_ssid
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(iface.name.as_str())
    } else {
        iface.name.as_str()
    }
}

impl Render for NetworkModule {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().clone();
        let t = *cx.global::<Theme>();

        let feed = self.feed.read(cx);
        let physicals: Vec<&IfaceSnapshot> =
            feed.interfaces.iter().filter(|i| i.is_physical).collect();

        let mut row = div()
            .id("zbar-network-row")
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .on_hover(move |hovered, _w, cx| {
                let hovered = *hovered;
                entity.update(cx, |m, cx| {
                    if hovered {
                        m.open_popup(cx);
                    } else {
                        crate::popup_catcher::dismiss_owned(cx);
                    }
                });
            });

        if physicals.is_empty() {
            row = row.child(
                theme::pill(cx)
                    .bg(gpui::Hsla::transparent_black())
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(div().text_color(t.urgent).child("󰤭"))
                    .child(div().text_color(t.urgent).child("Off")),
            );
            return row;
        }

        for iface in physicals {
            let idx = iface.index;
            let up = iface.operstate.is_up();
            let icon = if iface.is_wireless { "󰤨" } else { "󰈀" };
            let icon_color = if up { t.success } else { t.urgent };
            let text_color = if up { t.fg_dim } else { t.urgent };
            let label = physical_label(iface).to_string();

            let mut pill = theme::pill(cx)
                .bg(gpui::Hsla::transparent_black())
                .flex()
                .items_center()
                .gap_0p5()
                .child(div().text_color(icon_color).child(icon.to_string()))
                .child(div().text_color(text_color).child(label));

            if up {
                let (rx, tx) = feed.rates_for(idx);
                let rate = format!("↓{} ↑{}", format_rate_short(rx), format_rate_short(tx));
                pill = pill.child(
                    div()
                        .w(px(78.))
                        .flex()
                        .justify_end()
                        .overflow_x_hidden()
                        .text_color(t.fg_dim)
                        .child(rate),
                );
            }

            row = row.child(pill);
        }
        row
    }
}
