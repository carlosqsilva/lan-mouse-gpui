//! GPUI frontend, meant to replace the GTK one.
//!
//! Connects to a running daemon.

mod access;
mod client_row;
mod daemon;
#[cfg(target_os = "macos")]
mod macos_status_item;
mod main_view;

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

/// Closes the window, reopens it through the menu bar item and for a new
/// request, and quits through the menu bar item.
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

fn main() {
    env_logger::init_from_env(env_logger::Env::default().filter_or("LAN_MOUSE_LOG_LEVEL", "info"));

    // The default quit mode keeps the app running without windows on macOS,
    // and quits with the last window on Linux.
    let app = application().with_assets(assets::Assets);
    app.on_reopen(show_main_window);
    app.run(|cx| {
        init(cx);
        Daemon::init(cx);
        cx.on_window_closed(|cx, _| {
            log::info!("window closed");
            cx.set_global(MainWindow::Closed);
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
        setup_status_item(cx);
        show_main_window(cx);
        #[cfg(target_os = "macos")]
        if std::env::args().any(|arg| arg == "--self-test") {
            self_test(cx);
        }
    });
}
