use std::collections::BTreeMap;

use gpui_kit::base::{Tab, Tabs};
use gpui_kit::component::{
    Sizable,
    alert::Alert,
    button::{Button as OldButton, ButtonVariants},
    scroll::ScrollableElement,
};
use gpui_kit::{prelude::FluentBuilder, *};
use lan_mouse_ipc::{ClientHandle, Status};

use crate::{
    access::{AllowedDevices, Requests},
    arrangement::{Arrangement, DeviceClicked},
    client_row::ClientRow,
    controls::{Button, ICON, Icon, card, heading, scroll_list},
    daemon::Daemon,
    style::{self, PlatformStyle, style},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Devices,
    ThisComputer,
}

pub struct MainView {
    daemon: Entity<Daemon>,
    page: Page,
    rows: BTreeMap<ClientHandle, Entity<ClientRow>>,
    arrangement: Entity<Arrangement>,
    requests: Entity<Requests>,
    allowed_devices: Entity<AllowedDevices>,
    rows_scroll: ScrollHandle,
    /// only for windows that are too small for everything but the list
    page_scroll: ScrollHandle,
}

impl MainView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        style::sync(window, cx);
        cx.observe_window_appearance(window, |_, window, cx| {
            style::sync(window, cx);
        })
        .detach();

        let daemon = Daemon::global(cx);
        cx.observe_in(&daemon, window, |this, _, window, cx| {
            this.update_rows(window, cx);
        })
        .detach();
        let arrangement = cx.new(Arrangement::new);
        cx.subscribe_in(&arrangement, window, |this, _, event, window, cx| {
            let DeviceClicked(handle) = event;
            this.edit(*handle, window, cx);
        })
        .detach();
        // the window was opened because of the request
        let page = match daemon.read(cx).requests.is_empty() {
            true => Page::Devices,
            false => Page::ThisComputer,
        };
        let allowed_devices = cx.new(|cx| AllowedDevices::new(window, cx));
        // renders a part of this view
        cx.observe(&allowed_devices, |_, _, cx| cx.notify())
            .detach();
        let mut this = Self {
            daemon,
            page,
            arrangement,
            rows: Default::default(),
            requests: cx.new(|cx| Requests::new(window, cx)),
            allowed_devices,
            rows_scroll: Default::default(),
            page_scroll: Default::default(),
        };
        this.update_rows(window, cx);
        this
    }

    fn update_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handles: Vec<_> = self.daemon.read(cx).clients.keys().copied().collect();
        self.rows.retain(|handle, row| {
            let keep = handles.contains(handle);
            if !keep {
                row.update(cx, |row, _| row.set_removed());
            }
            keep
        });
        for handle in handles {
            match self.rows.get(&handle) {
                Some(row) => row.update(cx, |row, cx| row.refresh(window, cx)),
                None => {
                    let row = cx.new(|cx| ClientRow::new(handle, window, cx));
                    cx.observe(&row, |this, _, cx| this.update_selection(cx))
                        .detach();
                    self.rows.insert(handle, row);
                }
            }
        }
        let created = self.daemon.update(cx, |daemon, _| daemon.take_created());
        if let Some(handle) = created {
            self.edit(handle, window, cx);
        }
        self.update_selection(cx);
        cx.notify();
    }

    /// Highlights the devices whose settings are open.
    fn update_selection(&mut self, cx: &mut Context<Self>) {
        let open = self.rows.iter().filter(|(_, row)| row.read(cx).is_open());
        let open = open.map(|(handle, _)| *handle).collect();
        self.arrangement
            .update(cx, |arrangement, cx| arrangement.set_selected(open, cx));
    }

    /// Opens the settings of a device.
    fn edit(&mut self, handle: ClientHandle, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.rows.keys().position(|other| *other == handle) else {
            return;
        };
        self.rows[&handle].update(cx, |row, cx| row.edit(window, cx));
        self.rows_scroll.scroll_to_item(index);
        cx.notify();
    }

    fn render_tab(&self, page: Page, style: &PlatformStyle, cx: &mut Context<Self>) -> Tab {
        let PlatformStyle {
            colors, metrics, ..
        } = *style;
        let (id, label, icon) = match page {
            Page::Devices => ("tab-devices", "Devices", Icon::Devices),
            Page::ThisComputer => ("tab-this-computer", "This computer", Icon::Computer),
        };
        let selected = self.page == page;
        let requests = match page {
            Page::Devices => 0,
            Page::ThisComputer => self.daemon.read(cx).requests.len(),
        };
        let accessibility_label = match requests {
            0 => label.to_owned(),
            1 => format!("{label}, 1 device is asking"),
            n => format!("{label}, {n} devices are asking"),
        };
        let badge = (requests > 0).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(16.))
                .rounded_full()
                .bg(colors.accent)
                .text_color(colors.on_accent_text)
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(requests.to_string())
        });
        let tab = Tab::new(id)
            .selected(selected)
            .accessibility_label(accessibility_label)
            .gap(px(8.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            }));
        let tab = match style.is_macos() {
            true => tab
                .h(px(26.))
                .px(px(16.))
                .rounded_full()
                .map(|tab| match selected {
                    true => tab
                        .bg(colors.segmented_selected_bg)
                        .shadow_sm()
                        .font_weight(FontWeight::SEMIBOLD),
                    false => tab.bg(colors.segmented_bg),
                }),
            false => tab
                .h_full()
                .px(px(18.))
                // keeps the label in place
                .pb(px(3.))
                .border_t_3()
                .map(|tab| match selected {
                    true => tab.border_color(colors.accent).bg(colors.window_bg),
                    false => tab
                        .border_color(transparent_black())
                        .hover(|tab| tab.bg(colors.text.opacity(0.05))),
                })
                .child(icon.view(ICON, colors.text)),
        };
        let focus = match style.is_macos() {
            true => style.focus_ring(),
            // an outline would be cut off at the top
            false => vec![
                BoxShadow::new(px(0.), px(0.), colors.focus_ring)
                    .spread_radius(metrics.focus_ring)
                    .inset(),
            ],
        };
        tab.focus_visible(|tab| tab.shadow(focus))
            .child(label)
            .children(badge)
    }

    /// The top of the window, with the tabs unless something has to be fixed
    /// first.
    fn render_title_area(
        &self,
        tabs: bool,
        style: &PlatformStyle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = style.colors;
        let tabs = tabs.then(|| {
            Tabs::new("tabs")
                .flex()
                .items_center()
                .child(self.render_tab(Page::Devices, style, cx))
                .child(self.render_tab(Page::ThisComputer, style, cx))
        });
        let area = div()
            .id("title-area")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(style.metrics.title_area_height);
        if !style.is_macos() {
            // the title bar is above it
            return area.when_some(tabs, |area, tabs| {
                let line = div().h(px(1.)).bg(colors.card_border);
                area.bg(colors.titlebar_and_tab_strip_bg)
                    .child(line.absolute().left_0().right_0().bottom_0())
                    // the selected tab covers the line
                    .child(tabs.h_full())
            });
        }
        area.on_mouse_down(MouseButton::Left, |event, window, _| {
            match event.click_count {
                2 => window.titlebar_double_click(),
                _ => window.start_window_move(),
            }
        })
        .map(|area| match tabs {
            Some(tabs) => area.child(
                tabs.h(px(30.))
                    .p(px(2.))
                    .rounded_full()
                    .bg(colors.segmented_bg),
            ),
            None => area.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Lan Mouse"),
            ),
        })
    }

    fn render_devices(&self, style: &PlatformStyle, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let add = Button::new("add", "Add")
            .icon(Icon::Plus)
            .on_click(cx.listener(|this, _, _, cx| {
                this.daemon.update(cx, |daemon, _| daemon.create_client());
            }));
        let rows = self.rows.values();
        let list = match self.rows.len() {
            0 => card(style).px(px(12.)).py(px(11.)).child(
                div()
                    .text_color(style.colors.text_secondary)
                    .child("No devices yet. Add the computer you want to control."),
            ),
            _ => scroll_list(
                "devices",
                &self.rows_scroll,
                rows.map(|row| row.clone().into_any_element()),
                style.metrics.device_row_height,
                style,
            ),
        };
        vec![
            self.arrangement.clone().into_any_element(),
            heading("Devices to control", Some(add), style).into_any_element(),
            list.into_any_element(),
        ]
    }

    #[cfg(target_os = "macos")]
    fn accessibility_alert() -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .child(
                Alert::warning(
                    "accessibility",
                    "Turn on Lan Mouse in System Settings → Privacy & Security → Accessibility. \
                     If you started it from a terminal, turn on the terminal instead. \
                     Lan Mouse continues by itself.",
                )
                .title("Lan Mouse needs your permission"),
            )
            .child(
                div().flex().justify_end().child(
                    OldButton::new("open-settings")
                        .primary()
                        .small()
                        .label("Open System Settings")
                        .on_click(|_, _, _| crate::macos_accessibility::open_settings()),
                ),
            )
    }

    fn disabled_alert(
        &self,
        id: &'static str,
        message: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Alert::warning((id, 0usize), message)),
            )
            .child(
                OldButton::new(id)
                    .small()
                    .label("Try again")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.daemon.update(cx, |daemon, cx| daemon.retry_input(cx));
                    })),
            )
    }
}

impl MainView {
    fn render_messages(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let daemon = self.daemon.read(cx);
        let connected = daemon.is_connected();
        let accessibility = daemon.accessibility;
        let mut messages = Vec::new();
        #[cfg(target_os = "macos")]
        if !accessibility {
            messages.push(Self::accessibility_alert().into_any_element());
        }
        let capture_disabled = accessibility && daemon.capture == Some(Status::Disabled);
        let emulation_disabled = accessibility && daemon.emulation == Some(Status::Disabled);
        let error = daemon.error.clone();
        if !connected {
            if daemon.starting {
                messages.push(div().child("Starting…").into_any_element());
            } else if accessibility {
                messages.push(
                    OldButton::new("start")
                        .label("Start")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.daemon
                                .update(cx, |daemon, cx| daemon.start_service(cx));
                        }))
                        .into_any_element(),
                );
            }
            return messages;
        }
        if let Some(error) = error {
            let alert = Alert::error("error", error).on_close(cx.listener(|this, _, _, cx| {
                this.daemon.update(cx, |daemon, cx| {
                    daemon.error = None;
                    cx.notify();
                });
            }));
            messages.push(alert.into_any_element());
        }
        for (disabled, id, message) in [
            (
                capture_disabled,
                "enable-capture",
                "Input capture is off: this computer can't control other devices.",
            ),
            (
                emulation_disabled,
                "enable-emulation",
                "Input emulation is off: other devices can't control this computer.",
            ),
        ] {
            if disabled {
                messages.push(self.disabled_alert(id, message, cx).into_any_element());
            }
        }
        messages
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let style = style(cx);
        let PlatformStyle {
            colors, metrics, ..
        } = style;
        let connected = self.daemon.read(cx).is_connected();
        let content = match (connected, self.page) {
            (false, _) => Vec::new(),
            (true, Page::Devices) => self.render_devices(&style, cx),
            (true, Page::ThisComputer) => {
                let mut parts = vec![self.requests.clone().into_any_element()];
                parts.extend(
                    self.allowed_devices
                        .update(cx, |devices, cx| devices.render_parts(&style, cx)),
                );
                parts
            }
        };
        let page = div()
            .id(match self.page {
                Page::Devices => "page-devices",
                Page::ThisComputer => "page-this-computer",
            })
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.page_scroll)
            .pt(metrics.content_top)
            .px(metrics.content_padding)
            .pb(metrics.content_padding)
            .children(self.render_messages(cx))
            .children(content);
        div()
            .id("main")
            .flex()
            .flex_col()
            .size_full()
            .bg(colors.window_bg)
            .text_color(colors.text)
            .text_size(metrics.text)
            .line_height(metrics.line)
            .child(self.render_title_area(connected, &style, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(page)
                    .vertical_scrollbar(&self.page_scroll),
            )
    }
}
