//! Problems that affect the whole app, and what to do about them.

use gpui_kit::*;
use lan_mouse_ipc::{FrontendRequest, Status};

use crate::{
    controls::{Button, Icon, IconButton, Message, Severity, card, divider, small_text},
    daemon::Daemon,
    main_view::MainView,
    style::{PlatformStyle, style},
};

/// Shown above the content of both tabs.
pub fn messages(
    details: bool,
    daemon: &Entity<Daemon>,
    cx: &mut Context<MainView>,
) -> Vec<Message> {
    let Daemon {
        accessibility,
        capture,
        emulation,
        error,
        ..
    } = daemon.read(cx);
    let capture_off = *capture == Some(Status::Disabled);
    let emulation_off = *emulation == Some(Status::Disabled);
    let error = error.clone();
    // without the permission, the other two can't work either
    let sharing = match *accessibility {
        false => Some(permission()),
        true => sharing_off(capture_off, emulation_off).map(|(title, text)| {
            let daemon = daemon.downgrade();
            Message::new(Severity::Warning, title, text).button(
                Button::new("retry", "Try Again")
                    .primary()
                    .on_click(move |_, _, cx| {
                        let _ = daemon.update(cx, |daemon, cx| daemon.retry_input(cx));
                    }),
            )
        }),
    };
    let not_saved = error.map(|error| not_saved(error, details, daemon.downgrade(), cx));
    sharing.into_iter().chain(not_saved).collect()
}

fn permission() -> Message {
    Message::new(
        Severity::Warning,
        "Allow Lan Mouse to control this Mac",
        "Turn on Lan Mouse in System Settings > Privacy & Security > Accessibility. \
         If you started it from a terminal, turn on the terminal instead. \
         Lan Mouse continues by itself.",
    )
    .button(open_settings_button())
}

fn open_settings_button() -> Button {
    Button::new("open-settings", "Open System Settings")
        .primary()
        .on_click(|_, _, _| {
            #[cfg(target_os = "macos")]
            crate::macos_accessibility::open_settings()
        })
}

/// Title and text if at least one of them is off.
fn sharing_off(capture_off: bool, emulation_off: bool) -> Option<(&'static str, &'static str)> {
    match (capture_off, emulation_off) {
        (false, false) => None,
        (true, false) => Some((
            "This computer can’t control other devices",
            "Lan Mouse stopped reading its mouse and keyboard.",
        )),
        (false, true) => Some((
            "Other devices can’t control this computer",
            "Lan Mouse stopped accepting their mouse and keyboard.",
        )),
        (true, true) => Some((
            "Mouse and keyboard sharing is off",
            "Your devices can’t control each other until it’s back on.",
        )),
    }
}

/// The only error that the daemon reports on its own is a failed save.
fn not_saved(
    error: String,
    details: bool,
    daemon: WeakEntity<Daemon>,
    cx: &mut Context<MainView>,
) -> Message {
    let text = match save_error_cause(&error) {
        Some(cause) => format!("{cause} Unsaved changes are lost when it quits."),
        None => "Unsaved changes are lost when Lan Mouse quits.".into(),
    };
    let retry = daemon.clone();
    Message::new(Severity::Error, "Couldn’t save your changes", text)
        .details(details.then(|| error.into()))
        .button(
            Button::new(
                "details",
                if details {
                    "Hide Details"
                } else {
                    "Show Details"
                },
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_error_details(cx))),
        )
        .button(
            Button::new("save", "Try Again")
                .primary()
                .on_click(move |_, _, cx| {
                    let _ = retry.update(cx, |daemon, cx| {
                        daemon.request(FrontendRequest::SaveConfiguration);
                        daemon.dismiss_error(cx);
                    });
                }),
        )
        .dismiss(IconButton::new(
            "dismiss",
            Icon::Close,
            "Dismiss",
            move |_, _, cx| {
                let _ = daemon.update(cx, |daemon, cx| daemon.dismiss_error(cx));
            },
        ))
}

/// Goes by the text, as the numbers differ between systems.
fn save_error_cause(error: &str) -> Option<&'static str> {
    let error = error.to_lowercase();
    let has = |text| error.contains(text);
    if has("permission denied") || has("not permitted") || has("read-only") {
        Some("Lan Mouse isn’t allowed to write to its settings file.")
    } else if has("no space left") {
        Some("The disk is full.")
    } else {
        None
    }
}

/// Takes the place of the tabs while the daemon does not run.
pub fn not_connected(daemon: &Entity<Daemon>, cx: &App) -> AnyElement {
    let style = style(cx);
    let Daemon {
        accessibility,
        starting,
        ..
    } = daemon.read(cx);
    if !accessibility {
        // the daemon is started once it is granted
        let step = |number: &'static str, text: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(40.))
                .px(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded_full()
                        .border_1()
                        .border_color(style.colors.text_secondary)
                        .text_size(px(11.))
                        .child(number),
                )
                .child(text)
        };
        let steps = card(&style)
            .w_full()
            .mt(px(18.))
            .child(step("1", "Open Privacy & Security > Accessibility."))
            .child(divider(&style))
            .child(step("2", "Turn on Lan Mouse."));
        return full_window(
            Icon::Lock,
            "Allow Lan Mouse to control this Mac",
            "macOS asks for this before an app can use your mouse and keyboard.",
            Some(steps),
            open_settings_button(),
            "Lan Mouse starts by itself once it’s allowed. \
             If you started it from a terminal, turn on the terminal instead.",
            &style,
        );
    }
    if *starting {
        return div()
            .m_auto()
            .text_color(style.colors.text_secondary)
            .child("Starting…")
            .into_any_element();
    }
    let daemon = daemon.downgrade();
    full_window(
        Icon::Mouse,
        "Lan Mouse isn’t running",
        "Your mouse and keyboard only work on this computer until you start it.",
        None,
        Button::new("start", "Start Lan Mouse")
            .primary()
            .on_click(move |_, _, cx| {
                let _ = daemon.update(cx, |daemon, cx| daemon.start_service(cx));
            }),
        "Your devices and settings are saved.",
        &style,
    )
}

fn full_window(
    icon: Icon,
    title: &'static str,
    text: &'static str,
    steps: Option<Div>,
    button: Button,
    note: &'static str,
    style: &PlatformStyle,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .w(px(350.))
        .m_auto()
        .text_center()
        .child(icon.view(px(64.), style.colors.text_secondary))
        .child(
            div()
                .mt(px(18.))
                .text_size(px(18.))
                .line_height(px(24.))
                .font_weight(style.metrics.heading_weight)
                .child(title),
        )
        .child(div().mt(px(8.)).line_height(px(20.)).child(text))
        .children(steps)
        .child(div().mt(px(18.)).child(button))
        .child(
            small_text(style)
                .mt(px(16.))
                .line_height(px(18.))
                .child(note),
        )
        // centered in the window, not only below the title area
        .pb(style.metrics.title_area_height)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // not a glob: `gpui_kit::test` would replace the standard `#[test]`
    use super::{save_error_cause, sharing_off};

    #[test]
    fn causes_of_save_errors() {
        for error in [
            "Permission denied (os error 13)",
            "Operation not permitted (os error 1)",
            "Read-only file system (os error 30)",
        ] {
            let cause = save_error_cause(error).unwrap();
            assert!(cause.contains("isn’t allowed"), "{error}");
        }
        assert_eq!(
            save_error_cause("No space left on device (os error 28)"),
            Some("The disk is full.")
        );
        assert_eq!(save_error_cause("something else"), None);
    }

    #[test]
    fn one_message_if_both_are_off() {
        assert_eq!(sharing_off(false, false), None);
        let titles = [(true, false), (false, true), (true, true)]
            .map(|(capture, emulation)| sharing_off(capture, emulation).unwrap().0);
        assert_ne!(titles[0], titles[1]);
        assert_eq!(titles[2], "Mouse and keyboard sharing is off");
    }
}
