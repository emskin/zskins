use gpui::{
    div, prelude::*, px, App, Context, DisplayId, Entity, IntoElement, ParentElement, Render,
    Styled, Window,
};
use zbar::modules::battery::BatteryModule;
use zbar::modules::brightness::BrightnessModule;
use zbar::modules::cpu_mem::CpuMemModule;
use zbar::modules::network::{NetworkFeed, NetworkModule};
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
#[derive(Clone)]
pub struct SharedModules {
    network: Entity<NetworkFeed>,
    workspaces: Entity<WorkspaceFeed>,
    window_title: Entity<WindowTitleModule>,
    tray: Entity<TrayModule>,
    volume: Entity<VolumeModule>,
    pub brightness: Entity<BrightnessModule>,
    battery: Entity<BatteryModule>,
    cpu_mem: Entity<CpuMemModule>,
}

impl SharedModules {
    pub fn new(cx: &mut App) -> Self {
        let backend = zbar::backend::detect::detect_backend();
        Self {
            network: cx.new(NetworkFeed::new),
            workspaces: cx.new(|cx| WorkspaceFeed::new(backend, cx)),
            window_title: cx.new(WindowTitleModule::new),
            tray: cx.new(TrayModule::new),
            volume: cx.new(VolumeModule::new),
            brightness: cx.new(BrightnessModule::new),
            battery: cx.new(BatteryModule::new),
            cpu_mem: cx.new(CpuMemModule::new),
        }
    }
}

pub struct Bar {
    shared: SharedModules,
    workspaces: Entity<WorkspacesModule>,
    network: Entity<NetworkModule>,
    settings: Entity<SettingsModule>,
    quicksettings: Entity<QuickSettingsModule>,
}

impl Bar {
    pub fn new(
        shared: &SharedModules,
        display_id: DisplayId,
        output_name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_global::<Theme>(|_, cx| cx.notify()).detach();
        Self {
            shared: shared.clone(),
            workspaces: cx
                .new(|cx| WorkspacesModule::new(shared.workspaces.clone(), output_name, cx)),
            network: cx.new(|cx| NetworkModule::new(display_id, shared.network.clone(), cx)),
            settings: cx.new(|cx| SettingsModule::new(display_id, cx)),
            quicksettings: cx.new(|cx| {
                QuickSettingsModule::new(
                    display_id,
                    shared.volume.clone(),
                    shared.brightness.clone(),
                    shared.battery.clone(),
                    shared.network.clone(),
                    cx,
                )
            }),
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
                    .child(self.shared.window_title.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(theme::MODULE_GAP)
                    .child(self.shared.tray.clone())
                    .child(separator(cx))
                    .child(self.network.clone())
                    .child(separator(cx))
                    .child(self.shared.volume.clone())
                    .child(self.shared.brightness.clone())
                    .child(separator(cx))
                    .child(self.shared.cpu_mem.clone())
                    .child(self.shared.battery.clone())
                    .child(separator(cx))
                    .child(self.quicksettings.clone())
                    .child(separator(cx))
                    .child(self.settings.clone()),
            )
    }
}
