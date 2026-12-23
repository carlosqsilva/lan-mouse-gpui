//! Graphical frontend, based on GPUI.
//!
//! Talks to the daemon, which runs in its own process.

mod access;
mod client_row;
mod daemon;
#[cfg(target_os = "macos")]
mod macos_accessibility;
#[cfg(target_os = "macos")]
// some functions are only used by the self-test
#[cfg_attr(not(feature = "driver"), allow(dead_code))]
mod macos_status_item;
mod main_view;
#[cfg(target_os = "linux")]
mod wayland;

use std::io;

use gpui_kit::*;

use daemon::{Daemon, NewRequest};
use main_view::MainView;

/// Must match the desktop file name for KDE to find the icon on Wayland.
const APP_ID: &str = "de.feschber.LanMouse";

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
        #[cfg(target_os = "linux")]
        let window_id = match state {
            MainWindow::Open(window) => {
                let id = wayland::export_window(window, cx).await;
                if id.is_none() {
                    log::warn!("could not export the window, permission prompts are not attached");
                }
                id
            }
            _ => None,
        };
        cx.update(|cx| {
            cx.set_global(state);
            #[cfg(target_os = "linux")]
            Daemon::global(cx).update(cx, |daemon, _| daemon.set_window_id(window_id));
        });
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

/// Closes the window, reopens it through the menu bar item and for a new
/// request, and quits through the menu bar item.
#[cfg(all(target_os = "macos", feature = "driver"))]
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
        cx.update(|cx| {
            for window in cx.windows() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        });
        pause().await;
        cx.update(|cx| Daemon::global(cx).update(cx, |_, cx| cx.emit(NewRequest)));
        pause().await;
        log::info!("self-test: windows after a new request: {}", windows());
        perform_menu_action(StatusItemEvent::Quit);
        pause().await;
        log::error!("self-test: still running after menu Quit");
    })
    .detach();
}

/// Controls the daemon process.
pub trait Service: 'static {
    /// Whether the daemon was started by this process.
    fn is_owned(&self) -> bool;
    /// Does nothing if any daemon is already running.
    fn start(&mut self) -> io::Result<()>;
    /// Does nothing if the daemon was not started by this process.
    fn stop(&mut self) -> io::Result<()>;
}

/// Watches the Accessibility permission, there is no notification for it.
#[cfg(target_os = "macos")]
fn watch_accessibility(cx: &mut App) {
    use std::time::Duration;

    macos_accessibility::request();
    let daemon = Daemon::global(cx);
    let mut granted = macos_accessibility::is_granted();
    daemon.update(cx, |daemon, _| daemon.accessibility = granted);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if granted == macos_accessibility::is_granted() {
                continue;
            }
            granted = !granted;
            log::info!("accessibility permission granted: {granted}");
            cx.update(|cx| {
                daemon.update(cx, |daemon, cx| daemon.set_accessibility(granted, cx));
                if granted {
                    macos_accessibility::request();
                } else {
                    // explain why sharing stopped
                    show_main_window(cx);
                }
            });
        }
    })
    .detach();
}

/// Runs the frontend on the main thread until the user quits.
///
/// Stops the service when quitting. Does not return on macOS.
pub fn run(service: impl Service) {
    // The default quit mode keeps the app running without windows on macOS,
    // and quits with the last window on Linux.
    let app = application().with_assets(assets::Assets);
    app.on_reopen(show_main_window);
    app.run(move |cx| {
        init(cx);
        Daemon::init(service, cx);
        cx.on_app_quit(|cx| {
            Daemon::global(cx).update(cx, |daemon, _| daemon.stop_service());
            async {}
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            log::info!("window closed");
            cx.set_global(MainWindow::Closed);
            // a daemon that keeps running must not use it any more
            #[cfg(target_os = "linux")]
            Daemon::global(cx).update(cx, |daemon, _| daemon.set_window_id(None));
        })
        .detach();
        cx.subscribe(&Daemon::global(cx), |_, _: &NewRequest, cx| {
            // an open window already shows the request, so don't take the focus
            if matches!(cx.default_global(), MainWindow::Closed) {
                show_main_window(cx);
            }
        })
        .detach();
        #[cfg(target_os = "macos")]
        {
            setup_status_item(cx);
            watch_accessibility(cx);
        }
        // e.g. for a login item that should only show up in the menu bar
        if cfg!(not(target_os = "macos")) || std::env::var_os("LAN_MOUSE_HIDDEN").is_none() {
            show_main_window(cx);
        }
        #[cfg(all(target_os = "macos", feature = "driver"))]
        if std::env::var_os("LAN_MOUSE_SELF_TEST").is_some() {
            self_test(cx);
        }
    });
}
