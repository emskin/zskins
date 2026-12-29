use gpui::{
    div, prelude::*, px, App, Context, DisplayId, Entity, IntoElement, ParentElement, Render,
    Styled, Window,
};
use std::sync::Arc;
use zbar::backend::WorkspaceBackend;
use zbar::modules::battery::BatteryModule;
use zbar::modules::brightness::BrightnessModule;
use zbar::modules::cpu_mem::CpuMemModule;
use zbar::modules::network::NetworkModule;
// Clock lives inside the QuickSettings cluster; no standalone clock module.
use zbar::modules::quicksettings::QuickSettingsModule;
use zbar::modules::settings::SettingsModule;
use zbar::modules::tray::TrayModule;
use zbar::modules::volume::VolumeModule;
use zbar::modules::window_title::WindowTitleModule;
use zbar::modules::workspaces::{WorkspaceFeed, WorkspacesModule};
use zbar::theme;
use ztheme::Theme;

/// These modules own long-lived connections, subscriptions and polling
/// tasks. Their lifetime is the application, even with no attached outputs.
pub struct SharedModules {
    workspaces: Entity<WorkspaceFeed>,
    window_title: Entity<WindowTitleModule>,
    tray: Entity<TrayModule>,
    volume: Entity<VolumeModule>,
    pub brightness: Entity<BrightnessModule>,
    battery: Entity<BatteryModule>,
    cpu_mem: Entity<CpuMemModule>,
}

impl SharedModules {
    pub fn new(
        backend: Option<Arc<dyn WorkspaceBackend>>,
        primary: DisplayId,
        cx: &mut App,
    ) -> Self {
        Self {
            workspaces: cx.new(|cx| WorkspaceFeed::new(backend, cx)),
            window_title: cx.new(WindowTitleModule::new),
            tray: cx.new(|cx| TrayModule::new(Some(primary), cx)),
            volume: cx.new(VolumeModule::new),
            brightness: cx.new(BrightnessModule::new),
            battery: cx.new(BatteryModule::new),
            cpu_mem: cx.new(CpuMemModule::new),
        }
    }
}

pub struct Bar {
    display_id: Option<DisplayId>,
    workspaces: Entity<WorkspacesModule>,
    window_title: Entity<WindowTitleModule>,
    tray: Entity<TrayModule>,
    network: Entity<NetworkModule>,
    volume: Entity<VolumeModule>,
    brightness: Entity<BrightnessModule>,
    battery: Entity<BatteryModule>,
    cpu_mem: Entity<CpuMemModule>,
    settings: Entity<SettingsModule>,
    quicksettings: Entity<QuickSettingsModule>,
}

impl Bar {
    pub fn new(
        shared: &SharedModules,
        display_id: Option<DisplayId>,
        output_name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let SharedModules {
            workspaces,
            window_title,
            tray,
            volume,
            brightness,
            battery,
            cpu_mem,
        } = shared;
        cx.observe_global::<Theme>(|_, cx| cx.notify()).detach();
        let network = cx.new(|cx| NetworkModule::new(display_id, cx));
        let quicksettings = cx.new(|cx| {
            QuickSettingsModule::new(
                display_id,
                volume.clone(),
                brightness.clone(),
                battery.clone(),
                network.clone(),
                cx,
            )
        });
        Bar {
            display_id,
            workspaces: cx.new(|cx| WorkspacesModule::new(workspaces.clone(), output_name, cx)),
            window_title: window_title.clone(),
            tray: tray.clone(),
            network,
            volume: volume.clone(),
            brightness: brightness.clone(),
            battery: battery.clone(),
            cpu_mem: cpu_mem.clone(),
            settings: cx.new(|cx| SettingsModule::new(display_id, cx)),
            quicksettings,
        }
    }
}

fn separator(cx: &App) -> impl IntoElement {
    let t = cx.global::<Theme>();
    div().h(px(14.0)).w_px().bg(t.separator)
}

impl Render for Bar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity_id = cx.entity().entity_id();
        let t = *cx.global::<Theme>();
        // Stamp the tray entity with our display_id so its right-click
        // handlers — built during the upcoming render — capture the right
        // output for popup placement.
        let bar_display = self.display_id;
        self.tray
            .update(cx, |tray, _| tray.set_render_display(bar_display));
        div()
            .size_full()
            .flex()
            .items_center()
            .px(theme::PADDING_X)
            .bg(t.bg)
            .text_color(t.fg)
            .text_size(theme::FONT_SIZE)
            .on_mouse_move(move |_: &gpui::MouseMoveEvent, _window, cx| cx.notify(entity_id))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .child(self.workspaces.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.window_title.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(theme::MODULE_GAP)
                    .child(self.tray.clone())
                    .child(separator(cx))
                    .child(self.network.clone())
                    .child(separator(cx))
                    .child(self.volume.clone())
                    .child(self.brightness.clone())
                    .child(separator(cx))
                    .child(self.cpu_mem.clone())
                    .child(self.battery.clone())
                    .child(separator(cx))
                    .child(self.quicksettings.clone())
                    .child(separator(cx))
                    .child(self.settings.clone()),
            )
    }
}
