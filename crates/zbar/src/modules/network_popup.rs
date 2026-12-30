//! Layer-shell popup that shows per-interface network details sourced from
//! netlink (see `crate::net_info`).

use super::network::NetworkFeed;

use gpui::{
    actions, div, prelude::*, px, App, Context, Entity, FocusHandle, Focusable, Hsla, KeyBinding,
    MouseButton, MouseMoveEvent, Window,
};

use crate::net_info::{format_bytes, format_mac, format_rate_long, IfaceSnapshot, OperState};
use crate::theme;
use ztheme::Theme;

actions!(zbar_netpopup, [Dismiss]);

pub fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", Dismiss, Some("NetworkPopup"))]
}

pub struct NetworkPopup {
    feed: Entity<NetworkFeed>,
    selected: Option<u32>,
    hovered: Option<u32>,
    focus_handle: FocusHandle,
}

impl NetworkPopup {
    pub fn new(feed: Entity<NetworkFeed>, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<Theme>(|_, cx| cx.notify()).detach();
        cx.observe(&feed, |_, _, cx| cx.notify()).detach();
        Self {
            feed,
            selected: None,
            hovered: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, _cx: &mut Context<Self>) {
        window.remove_window();
    }

    fn sync_selection(&mut self, cx: &App) {
        let interfaces = self.feed.read(cx).interfaces();
        let exists = |index: &u32| interfaces.iter().any(|iface| iface.index == *index);
        self.hovered = self.hovered.filter(exists);
        self.selected = self.selected.filter(exists).or_else(|| {
            interfaces
                .iter()
                .find(|i| i.is_physical && i.operstate.is_up())
                .or_else(|| interfaces.iter().find(|i| i.operstate.is_up()))
                .or_else(|| interfaces.first())
                .map(|i| i.index)
        });
    }
}

impl Focusable for NetworkPopup {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for NetworkPopup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *cx.global::<Theme>();
        self.sync_selection(cx);
        let left = self.render_iface_list(cx);
        let right = self.render_details(cx);

        div()
            .key_context("NetworkPopup")
            .track_focus(&self.focus_handle(cx))
            .on_action(cx.listener(Self::dismiss))
            .size_full()
            .bg(t.bg)
            .text_color(t.fg)
            .text_size(theme::FONT_SIZE)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p_2()
            .flex()
            .gap_2()
            .child(left)
            .child(right)
    }
}

impl NetworkPopup {
    fn render_iface_list(&self, cx: &mut Context<Self>) -> gpui::Div {
        let t = *cx.global::<Theme>();
        let mut col = div()
            .w(px(140.))
            .flex()
            .flex_col()
            .gap_1()
            .overflow_hidden();

        let entity = cx.entity().clone();
        let interfaces = self.feed.read(cx).interfaces();
        for iface in interfaces {
            let idx = iface.index;
            let is_selected = self.selected == Some(idx);
            let is_hovered = self.hovered == Some(idx);
            let (icon, icon_color) = iface_icon(iface, &t);
            let state_color = operstate_color(iface.operstate, &t);

            let bg = if is_selected {
                t.accent_soft
            } else if is_hovered {
                t.surface_hover
            } else {
                Hsla::transparent_black()
            };
            let text_color = if is_selected { t.fg } else { t.fg_dim };

            let entity_click = entity.clone();
            let entity_move = entity.clone();
            let row = div()
                .id(("iface", idx as usize))
                .flex()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(bg)
                .text_color(text_color)
                .cursor_pointer()
                .on_mouse_move(move |_e: &MouseMoveEvent, _w, cx| {
                    entity_move.update(cx, |m, cx| {
                        if m.hovered != Some(idx) {
                            m.hovered = Some(idx);
                            cx.notify();
                        }
                    });
                })
                .on_mouse_down(MouseButton::Left, move |_, _w, cx| {
                    entity_click.update(cx, |m, cx| {
                        m.selected = Some(idx);
                        cx.notify();
                    });
                })
                .child(div().text_color(icon_color).child(icon.to_string()))
                .child(div().flex_1().overflow_x_hidden().child(iface.name.clone()))
                .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(state_color));

            col = col.child(row);
        }

        if interfaces.is_empty() {
            col = col.child(
                div()
                    .text_color(t.fg_dim)
                    .child("no interfaces".to_string()),
            );
        }

        col
    }

    fn render_details(&self, cx: &App) -> gpui::Div {
        let t = *cx.global::<Theme>();
        let feed = self.feed.read(cx);
        let active = self.hovered.or(self.selected);
        let Some(iface) = feed.interfaces().iter().find(|i| Some(i.index) == active) else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(t.fg_dim)
                .child("select an interface".to_string());
        };

        let (icon, icon_color) = iface_icon(iface, &t);
        let state_color = operstate_color(iface.operstate, &t);

        let mac_text = iface.mac.map(format_mac).unwrap_or_else(|| "—".to_string());

        let (rx_bps, tx_bps) = feed.rates_for(iface.index);

        let mut col = div().flex_1().flex().flex_col().gap_0p5().overflow_hidden();

        col = col.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().text_color(icon_color).child(icon.to_string()))
                .child(div().child(iface.name.clone()))
                .child(
                    div()
                        .text_color(state_color)
                        .child(format!("[{}]", iface.operstate.as_str())),
                ),
        );

        if let Some(ssid) = iface.wifi_ssid.as_ref() {
            col = col.child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().text_color(t.fg_dim).child("SSID"))
                    .child(div().child(ssid.clone())),
            );
        }

        col = col.child(
            div()
                .flex()
                .gap_1()
                .child(div().text_color(t.fg_dim).child("MAC "))
                .child(div().child(mac_text)),
        );

        if iface.ipv4.is_empty() {
            col = col.child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().text_color(t.fg_dim).child("IPv4"))
                    .child(div().text_color(t.fg_dim).child("—".to_string())),
            );
        } else {
            for v in &iface.ipv4 {
                col = col.child(
                    div()
                        .flex()
                        .gap_1()
                        .child(div().text_color(t.fg_dim).child("IPv4"))
                        .child(div().overflow_x_hidden().child(v.to_string())),
                );
            }
        }

        if iface.ipv6.is_empty() {
            col = col.child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().text_color(t.fg_dim).child("IPv6"))
                    .child(div().text_color(t.fg_dim).child("—".to_string())),
            );
        } else {
            for v in &iface.ipv6 {
                col = col.child(
                    div()
                        .flex()
                        .gap_1()
                        .child(div().text_color(t.fg_dim).child("IPv6"))
                        .child(div().overflow_x_hidden().child(v.to_string())),
                );
            }
        }

        col = col.child(
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .text_color(t.success)
                        .child(format!("↓ {}", format_rate_long(rx_bps))),
                )
                .child(
                    div()
                        .text_color(t.accent)
                        .child(format!("↑ {}", format_rate_long(tx_bps))),
                ),
        );

        col = col.child(
            div()
                .flex()
                .gap_2()
                .text_color(t.fg_dim)
                .child(div().child(format!("Rx {}", format_bytes(iface.rx_bytes))))
                .child(div().child(format!("Tx {}", format_bytes(iface.tx_bytes)))),
        );

        col
    }
}

fn iface_icon(iface: &IfaceSnapshot, t: &Theme) -> (&'static str, Hsla) {
    let color = if iface.operstate.is_up() {
        t.success
    } else {
        t.fg_dim
    };
    if iface.is_wireless {
        ("\u{f0928}", color) // 󰤨
    } else {
        ("\u{f0200}", color) // 󰈀
    }
}

fn operstate_color(state: OperState, t: &Theme) -> Hsla {
    match state {
        OperState::Up => t.success,
        OperState::Down => t.urgent,
        OperState::Unknown => t.fg_dim,
    }
}
