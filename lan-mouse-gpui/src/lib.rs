//! Graphical frontend, based on GPUI.
//!
//! Talks to the daemon, which runs in its own process.

mod access;
mod arrangement;
#[cfg(not(target_os = "macos"))]
mod autostart;
#[cfg(target_os = "macos")]
#[path = "macos_autostart.rs"]
mod autostart;
mod client_row;
mod controls;
mod daemon;
#[cfg(target_os = "macos")]
mod macos_accessibility;
#[cfg(target_os = "macos")]
mod macos_colors;
#[cfg(target_os = "macos")]
// some functions are only used by the self-test
#[cfg_attr(not(feature = "driver"), allow(dead_code))]
mod macos_status_item;
mod main_view;
mod problems;
#[cfg(target_os = "linux")]
mod single_instance;
mod style;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(target_os = "linux")]
mod wayland;

use std::io;

use futures::{StreamExt, channel::mpsc::UnboundedReceiver};
use gpui_kit::*;

use daemon::{Daemon, NewRequest};
use main_view::MainView;

/// Must match the desktop file name for KDE to find the icon on Wayland.
const APP_ID: &str = "carlosqsilva.LanMouse";

/// Short hash of the commit this build was made from.
struct Commit(SharedString);

impl Global for Commit {}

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
    let mut hidden = None;
    match cx.default_global::<MainWindow>() {
        MainWindow::Opening => return,
        MainWindow::Open(window) => {
            let window = *window;
            let shown = window.update(cx, |_, window, _| {
                window.activate_window();
                // On Wayland, a window can't raise itself without a recent
                // click in it, but a new window is shown in front.
                cfg!(not(target_os = "linux")) || window.is_window_active()
            });
            match shown {
                Ok(true) => return,
                Ok(false) => hidden = Some(window),
                Err(_) => {}
            }
        }
        MainWindow::Closed => {}
    }

    cx.set_global(MainWindow::Opening);
    let metrics = style::style(cx).metrics;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, metrics.window, cx)),
        window_min_size: Some(metrics.min_window),
        titlebar: Some(TitlebarOptions {
            title: Some("Lan Mouse".into()),
            // the tabs take the place of the title on macOS, see `MainView`
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(18.), px(18.))),
        }),
        app_owns_titlebar_drag: true,
        // otherwise a compositor may leave drawing the title bar to the app
        window_decorations: Some(WindowDecorations::Server),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    let opened = open_window(options, cx, |window, cx| {
        log::info!("main window opened, GPU: {:?}", window.gpu_specs());
        cx.new(|cx| MainView::new(window, cx))
    });
    cx.spawn(async move |cx| {
        let state = match opened.await {
            Ok((window, _)) => {
                // only now, because closing the last window can quit the app
                if let Some(hidden) = hidden {
                    let _ = hidden.update(cx, |_, window, _| window.remove_window());
                }
                MainWindow::Open(window)
            }
            Err(e) => {
                log::error!("could not open the main window: {e:#}");
                hidden.map_or(MainWindow::Closed, MainWindow::Open)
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

/// Chosen in the menu bar on macOS or in the system tray on Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusItemEvent {
    Open,
    Quit,
}

fn handle_status_item(mut events: UnboundedReceiver<StatusItemEvent>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            log::info!("status item: {event:?}");
            cx.update(|cx| match event {
                StatusItemEvent::Open => show_main_window(cx),
                StatusItemEvent::Quit => cx.quit(),
            });
        }
    })
    .detach();
}

/// Keeps the app running without a window if there is a system tray to reopen
/// it from. Otherwise it quits with its window, which is shown even if the app
/// was started `hidden`.
#[cfg(target_os = "linux")]
fn setup_tray(hidden: bool, cx: &mut App) {
    use std::time::Duration;

    // the panel may start later than this app when logging in
    let mut retries = if hidden { 30 } else { 0 };
    cx.spawn(async move |cx| {
        loop {
            let executor = cx.background_executor();
            match executor.spawn(async { tray::setup() }).await {
                Ok(events) => {
                    return cx.update(|cx| {
                        cx.set_quit_mode(QuitMode::Explicit);
                        handle_status_item(events, cx);
                    });
                }
                Err(e) if retries == 0 => {
                    log::warn!("no system tray, closing the window quits: {e}");
                    break;
                }
                Err(e) => log::debug!("no system tray yet: {e}"),
            }
            retries -= 1;
            executor.timer(Duration::from_secs(1)).await;
        }
        if hidden {
            cx.update(show_main_window);
        }
    })
    .detach();
}

/// Closes the window, reopens it through the menu bar item and for a new
/// request, and quits through the menu bar item.
#[cfg(all(target_os = "macos", feature = "driver"))]
fn self_test(cx: &mut App) {
    use macos_status_item::{is_visible, perform_menu_action};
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
/// Starts the service, and stops it when quitting. Does not return on macOS.
///
/// If the frontend is already running, shows its window and returns instead.
///
/// `commit` is shown at the bottom of the window.
pub fn run(mut service: impl Service, commit: String) -> io::Result<()> {
    // macOS takes care of this itself, see `on_reopen`
    #[cfg(target_os = "linux")]
    let instance = match single_instance::acquire() {
        Ok(Some(instance)) => Some(instance),
        Ok(None) => {
            log::info!("already running, showing its window");
            return Ok(());
        }
        Err(e) => {
            log::warn!("could not check whether another instance is running: {e}");
            None
        }
    };
    service.start()?;

    // The default quit mode keeps the app running without windows on macOS,
    // and quits with the last window on Linux, see `setup_tray`.
    let app = application().with_assets(assets::Assets);
    app.on_reopen(show_main_window);
    app.run(move |cx| {
        init(cx);
        style::init(cx);
        cx.set_global(Commit(commit.into()));
        Daemon::init(service, cx);
        cx.on_app_quit(|cx| {
            Daemon::global(cx).update(cx, |daemon, _| daemon.stop_service());
            async {}
        })
        .detach();
        cx.on_window_closed(|cx, id| {
            log::info!("window closed");
            // not if it was replaced by a new one
            if !matches!(cx.default_global(), MainWindow::Open(window) if window.window_id() == id)
            {
                return;
            }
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
        let hidden = autostart::is_hidden_start();
        #[cfg(target_os = "macos")]
        {
            // No Dock icon: Lan Mouse lives in the menu bar.
            cx.set_activation_policy(ActivationPolicy::Accessory);
            handle_status_item(macos_status_item::setup(), cx);
            watch_accessibility(cx);
        }
        #[cfg(target_os = "linux")]
        {
            setup_tray(hidden, cx);
            if let Some(instance) = instance {
                handle_status_item(instance, cx);
            }
        }
        if hidden {
            // the daemon would wait for the window otherwise
            #[cfg(target_os = "linux")]
            Daemon::global(cx).update(cx, |daemon, _| daemon.set_window_id(None));
        } else {
            show_main_window(cx);
        }
        #[cfg(all(target_os = "macos", feature = "driver"))]
        if std::env::var_os("LAN_MOUSE_SELF_TEST").is_some() {
            self_test(cx);
        }
    });
    Ok(())
}
