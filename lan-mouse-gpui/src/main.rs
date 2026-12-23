//! Prototype answering whether GPUI can replace the GTK frontend.
//!
//! It is not connected to the daemon: the client list only lives in memory.

#[cfg(target_os = "macos")]
mod macos_status_item;

use gpui_kit::component::{
    ActiveTheme, Theme,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    switch::Switch,
};
use gpui_kit::*;

/// Must match the desktop file name for KDE to find the icon on Wayland.
const APP_ID: &str = "de.feschber.LanMouse";

struct Client {
    hostname: SharedString,
    active: bool,
}

struct MainView {
    hostname: Entity<InputState>,
    clients: Vec<Client>,
}

impl MainView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        cx.observe_window_appearance(window, |_, window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
        })
        .detach();
        Self {
            hostname: cx.new(|cx| InputState::new(window, cx).placeholder("Hostname")),
            clients: vec![Client {
                hostname: "example-client".into(),
                active: false,
            }],
        }
    }

    fn add_client(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hostname = self.hostname.read(cx).value();
        let hostname = hostname.trim();
        if hostname.is_empty() {
            return;
        }
        log::info!("added client {hostname}");
        self.clients.push(Client {
            hostname: hostname.to_owned().into(),
            active: false,
        });
        self.hostname
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }
}

impl Render for MainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let rows =
            self.clients.iter().enumerate().map(|(i, client)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_3()
                    .border_1()
                    .border_color(border)
                    .rounded_md()
                    .child(client.hostname.clone())
                    .child(Switch::new(("active", i)).checked(client.active).on_change(
                        cx.listener(move |this, active: &bool, _, cx| {
                            this.clients[i].active = *active;
                            log::info!("{} active: {active}", this.clients[i].hostname);
                            cx.notify();
                        }),
                    ))
            });

        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.hostname)))
                    .child(
                        Button::new("add")
                            .primary()
                            .label("Add")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_client(window, cx);
                            })),
                    ),
            )
            .children(rows)
    }
}

#[derive(Default)]
enum MainWindow {
    #[default]
    Closed,
    Opening,
    Open(AnyWindowHandle),
}

impl Global for MainWindow {}

/// Focuses the main window, opening it first if it was closed.
fn show_main_window(cx: &mut App) {
    cx.activate(true);
    match cx.default_global::<MainWindow>() {
        MainWindow::Opening => return,
        MainWindow::Open(window) => {
            let window = *window;
            if window
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return;
            }
        }
        MainWindow::Closed => {}
    }

    cx.set_global(MainWindow::Opening);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(480.), px(560.)), cx)),
        titlebar: Some(TitlebarOptions {
            title: Some("Lan Mouse".into()),
            ..Default::default()
        }),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    let opened = open_window(options, cx, |window, cx| {
        log::info!("main window opened, GPU: {:?}", window.gpu_specs());
        cx.new(|cx| MainView::new(window, cx))
    });
    cx.spawn(async move |cx| {
        let state = match opened.await {
            Ok((window, _)) => MainWindow::Open(window),
            Err(e) => {
                log::error!("could not open the main window: {e:#}");
                MainWindow::Closed
            }
        };
        cx.update(|cx| cx.set_global(state));
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn setup_status_item(cx: &mut App) {
    use futures::StreamExt;
    use macos_status_item::StatusItemEvent;

    // No Dock icon: Lan Mouse lives in the menu bar.
    cx.set_activation_policy(ActivationPolicy::Accessory);
    let mut events = macos_status_item::setup();
    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            log::info!("menu bar: {event:?}");
            cx.update(|cx| match event {
                StatusItemEvent::Open => show_main_window(cx),
                StatusItemEvent::Quit => cx.quit(),
            });
        }
    })
    .detach();
}

/// Closes the window, then reopens it and quits through the menu bar item.
#[cfg(target_os = "macos")]
fn self_test(cx: &mut App) {
    use macos_status_item::{StatusItemEvent, is_visible, perform_menu_action};
    use std::time::Duration;

    cx.spawn(async move |cx| {
        let pause = || cx.background_executor().timer(Duration::from_secs(1));
        let windows = || cx.update(|cx| cx.windows().len());

        pause().await;
        log::info!("self-test: menu bar item visible: {}", is_visible());
        log::info!("self-test: windows at start: {}", windows());
        cx.update(|cx| {
            for window in cx.windows() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        });
        pause().await;
        log::info!("self-test: windows after closing: {}", windows());
        perform_menu_action(StatusItemEvent::Open);
        pause().await;
        log::info!("self-test: windows after menu Open: {}", windows());
        perform_menu_action(StatusItemEvent::Quit);
        pause().await;
        log::error!("self-test: still running after menu Quit");
    })
    .detach();
}

fn main() {
    env_logger::init_from_env(env_logger::Env::default().filter_or("LAN_MOUSE_LOG_LEVEL", "info"));

    // The default quit mode keeps the app running without windows on macOS,
    // and quits with the last window on Linux.
    let app = application().with_assets(assets::Assets);
    app.on_reopen(show_main_window);
    app.run(|cx| {
        init(cx);
        cx.on_window_closed(|cx, _| {
            log::info!("window closed");
            cx.set_global(MainWindow::Closed);
        })
        .detach();
        #[cfg(target_os = "macos")]
        setup_status_item(cx);
        show_main_window(cx);
        #[cfg(target_os = "macos")]
        if std::env::args().any(|arg| arg == "--self-test") {
            self_test(cx);
        }
    });
}
