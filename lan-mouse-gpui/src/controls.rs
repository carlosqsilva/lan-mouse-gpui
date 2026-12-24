//! The controls of the window, in the look of the system.
//!
//! Behavior, keyboard support and accessibility come from the unstyled
//! controls of the component library.

use gpui_kit::base;
use gpui_kit::component::{
    input::{Input, InputState},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use gpui_kit::{prelude::FluentBuilder, *};

use crate::style::{Metrics, PlatformStyle, style};

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type ToggleHandler = Box<dyn Fn(bool, &mut Window, &mut App)>;
type SelectHandler = Box<dyn Fn(&mut Window, &mut App)>;

macro_rules! icons {
    ($($name:ident: $file:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($name,)*
        }

        impl Icon {
            fn data(self) -> &'static [u8] {
                match self {
                    $(Self::$name => include_bytes!(concat!("../icons/", $file, ".svg")),)*
                }
            }
        }
    };
}

icons! {
    Check: "check",
    ChevronDown: "chevron-down",
    ChevronRight: "chevron-right",
    Close: "close",
    Computer: "computer",
    Copy: "copy",
    Devices: "devices",
    Exclamation: "exclamation",
    Lock: "lock",
    Mouse: "mouse",
    Plus: "plus",
    Trash: "trash",
    Triangle: "triangle",
    TriangleMark: "triangle-mark",
}

impl Icon {
    pub fn view(self, size: Pixels, color: Hsla) -> Svg {
        svg()
            .data(self.data())
            .flex_none()
            .size(size)
            .text_color(color)
    }
}

/// size of icons in buttons and next to text
pub const ICON: Pixels = px(16.);

fn lighten(color: Hsla, amount: f32) -> Hsla {
    Hsla {
        l: (color.l + amount).clamp(0., 1.),
        ..color
    }
}

/// Moves the lightness away from that of the window.
fn hovered(color: Hsla, style: &PlatformStyle) -> Hsla {
    lighten(color, if style.dark { 0.04 } else { -0.03 })
}

fn pressed(color: Hsla, style: &PlatformStyle) -> Hsla {
    lighten(color, if style.dark { 0.09 } else { -0.08 })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    Normal,
    /// what most people want, at most one per message or form
    Primary,
    Destructive,
}

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    accessibility_label: Option<SharedString>,
    kind: ButtonKind,
    icon: Option<Icon>,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            accessibility_label: None,
            kind: ButtonKind::Normal,
            icon: None,
            on_click: None,
        }
    }

    pub fn primary(mut self) -> Self {
        self.kind = ButtonKind::Primary;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.kind = ButtonKind::Destructive;
        self
    }

    /// Only shown on systems where buttons usually have one.
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = style(cx);
        let PlatformStyle {
            colors, metrics, ..
        } = style;
        let destructive = self.kind == ButtonKind::Destructive;
        let (bg, border, text) = match self.kind {
            ButtonKind::Primary => (
                colors.primary_button_bg,
                colors.primary_button_border,
                colors.primary_button_text,
            ),
            _ if destructive && style.is_macos() => (
                colors.button_bg,
                colors.button_border,
                colors.delete_label_or_icon,
            ),
            _ => (colors.button_bg, colors.button_border, colors.text),
        };
        let icon = self.icon.filter(|_| !style.is_macos());
        let icon_color = match destructive {
            true => colors.delete_label_or_icon,
            false => text,
        };
        base::Button::new(self.id)
            .accessibility_label(self.accessibility_label.unwrap_or(self.label.clone()))
            .flex_none()
            .gap(px(8.))
            .h(metrics.control_height)
            // the border is part of the padding
            .px(metrics.button_padding - px(1.))
            .rounded(metrics.control_radius)
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(metrics.text)
            .text_color(text)
            .whitespace_nowrap()
            .hover(|this| this.bg(hovered(bg, &style)))
            .active(|this| this.bg(pressed(bg, &style)))
            .focus_visible(|this| this.shadow(style.focus_ring()))
            .children(icon.map(|icon| icon.view(ICON, icon_color)))
            .child(self.label)
            .when_some(self.on_click, |this, on_click| this.on_click(on_click))
    }
}

/// A button without a label or background.
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: Icon,
    label: SharedString,
    on_click: ClickHandler,
}

impl IconButton {
    pub fn new(
        id: impl Into<ElementId>,
        icon: Icon,
        label: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            on_click: Box::new(on_click),
        }
    }
}

impl RenderOnce for IconButton {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = style(cx);
        let PlatformStyle {
            colors, metrics, ..
        } = style;
        let color = match style.is_macos() {
            true => colors.text_secondary,
            false => colors.text,
        };
        let tooltip = self.label.clone();
        base::Button::new(self.id)
            .accessibility_label(self.label)
            .flex_none()
            .size(px(24.))
            .rounded(metrics.control_radius)
            .border_1()
            .border_color(transparent_black())
            .hover(|this| this.bg(colors.text.opacity(0.07)))
            .active(|this| this.bg(colors.text.opacity(0.14)))
            // a ring around it would also be visible behind the icon
            .focus_visible(|this| this.border_2().border_color(colors.accent))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(self.icon.view(ICON, color))
            .on_click(self.on_click)
    }
}

#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    checked: bool,
    label: SharedString,
    on_change: ToggleHandler,
}

impl Switch {
    pub fn new(
        id: impl Into<ElementId>,
        checked: bool,
        label: impl Into<SharedString>,
        on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            checked,
            label: label.into(),
            on_change: Box::new(on_change),
        }
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = style(cx);
        let PlatformStyle {
            colors,
            metrics,
            platform: _,
            dark: _,
        } = style;
        let macos = style.is_macos();
        let (track, border) = match (self.checked, macos) {
            (true, true) => (colors.accent, transparent_black()),
            (true, false) => (colors.tint_bg, colors.accent),
            (false, true) => (colors.off_bg, transparent_black()),
            (false, false) => (colors.off_bg, colors.control_outline_off),
        };
        let radius = metrics.switch.height / 2.;
        let end = metrics.switch.width - metrics.switch_thumb.width - metrics.switch_inset;
        let thumb = div()
            .absolute()
            // relative to the inside of the border
            .top((metrics.switch.height - metrics.switch_thumb.height) / 2. - px(1.))
            .left(
                if self.checked {
                    end
                } else {
                    metrics.switch_inset
                } - px(1.),
            )
            .w(metrics.switch_thumb.width)
            .h(metrics.switch_thumb.height)
            .rounded(metrics.switch_thumb.height / 2.)
            .map(|this| match macos {
                true => this.bg(white()).shadow_xs(),
                false => this.bg(colors.button_bg).border_1().border_color(border),
            });
        let on_change = self.on_change;
        base::Switch::new(self.id)
            .checked(self.checked)
            .accessibility_label(self.label)
            .flex_none()
            .relative()
            .w(metrics.switch.width)
            .h(metrics.switch.height)
            .rounded(radius)
            .border_1()
            .border_color(border)
            .bg(track)
            .hover(|this| this.bg(hovered(track, &style)))
            .focus_visible(|this| this.shadow(style.focus_ring()))
            .child(thumb)
            .on_change(move |checked, _, window, cx| on_change(checked, window, cx))
    }
}

/// One of several choices, to be used in a [`base::RadioGroup`].
#[derive(IntoElement)]
pub struct Radio {
    id: ElementId,
    checked: bool,
    label: SharedString,
    on_select: SelectHandler,
}

impl Radio {
    pub fn new(
        id: impl Into<ElementId>,
        checked: bool,
        label: impl Into<SharedString>,
        on_select: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            checked,
            label: label.into(),
            on_select: Box::new(on_select),
        }
    }
}

impl RenderOnce for Radio {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = style(cx);
        let PlatformStyle {
            colors, metrics, ..
        } = style;
        let macos = style.is_macos();
        let (bg, border, dot) = match (self.checked, macos) {
            (true, true) => (colors.accent, colors.accent, colors.on_accent_text),
            (true, false) => (colors.tint_bg, colors.accent, colors.tint_text),
            (false, _) => (
                colors.field_bg,
                colors.control_outline_off,
                transparent_black(),
            ),
        };
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focused = focus.is_focused(window) && window.last_input_was_keyboard();
        let on_select = self.on_select;
        base::Radio::new(self.id)
            .track_focus(&focus)
            .checked(self.checked)
            .accessibility_label(self.label.clone())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(metrics.radio)
                    .rounded_full()
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .when(focused, |this| this.shadow(style.focus_ring()))
                    .child(
                        div()
                            .size(if macos { px(6.) } else { px(8.) })
                            .rounded_full()
                            .bg(dot),
                    ),
            )
            .child(self.label)
            .on_change(move |_, _, window, cx| on_select(window, cx))
    }
}

#[derive(IntoElement)]
pub struct TextField {
    state: Entity<InputState>,
    label: SharedString,
    error: bool,
}

impl TextField {
    pub fn new(state: &Entity<InputState>, label: impl Into<SharedString>) -> Self {
        Self {
            state: state.clone(),
            label: label.into(),
            error: false,
        }
    }

    /// Marks the text as invalid, see [`field_error`] for the reason.
    pub fn error(mut self, error: bool) -> Self {
        self.error = error;
        self
    }
}

impl RenderOnce for TextField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = style(cx);
        let PlatformStyle {
            colors, metrics, ..
        } = style;
        let focused = self.state.focus_handle(cx).is_focused(window);
        let (border, width) = match (self.error, focused) {
            (true, _) => (colors.status_error, px(2.)),
            (false, true) => (colors.accent, px(1.)),
            (false, false) => (colors.field_border, px(1.)),
        };
        let input = Input::new(&self.state)
            .aria_label(self.label)
            .appearance(false)
            .size_full()
            .py_0()
            .px(px(8.) - width)
            .text_size(metrics.text);
        div()
            .w_full()
            .h(metrics.control_height)
            .rounded(metrics.control_radius)
            .border(width)
            .border_color(border)
            .bg(colors.field_bg)
            .when(focused, |this| {
                // the border is already a part of it
                let ring = metrics.focus_ring - if style.is_macos() { px(0.) } else { width };
                this.shadow(vec![
                    BoxShadow::new(px(0.), px(0.), colors.focus_ring).spread_radius(ring),
                ])
            })
            .child(Styled::h(input, metrics.control_height - width * 2.))
    }
}

/// The reason why the text of a field was not accepted.
pub fn field_error(text: impl Into<SharedString>, cx: &App) -> Div {
    let style = style(cx);
    div()
        .flex()
        .gap(px(8.))
        .min_w_0()
        .text_color(style.colors.error_text)
        .child(div().pt(px(1.)).child(error_icon(ICON, &style)))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// White exclamation mark on a red circle.
pub fn error_icon(size: Pixels, style: &PlatformStyle) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(size)
        .rounded_full()
        .bg(style.colors.status_error)
        .child(Icon::Exclamation.view(size, white()))
}

pub fn warning_icon(size: Pixels, style: &PlatformStyle) -> Div {
    let mark = Icon::TriangleMark.view(size, style.colors.warning_icon_mark);
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(Icon::Triangle.view(size, style.colors.warning_icon))
        .child(mark.absolute().top_0().left_0())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    Connected,
    /// nothing is wrong, but it is not connected either
    Idle,
    Problem,
}

/// A status in one line. The marker is what shows its kind, not the text.
pub fn status_line(
    id: impl Into<ElementId>,
    marker: Marker,
    text: String,
    cx: &App,
) -> Stateful<Div> {
    let style = style(cx);
    let colors = style.colors;
    let dot = || div().size(px(8.)).rounded_full();
    let marker = match marker {
        Marker::Connected => dot().bg(colors.status_connected),
        Marker::Idle => dot().border_2().border_color(colors.text_secondary),
        Marker::Problem => error_icon(px(12.), &style),
    };
    let tooltip = text.clone();
    small_text(&style)
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(12.))
                .child(marker),
        )
        .child(div().flex_1().min_w_0().truncate().child(text))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
}

/// For status and help texts.
pub fn small_text(style: &PlatformStyle) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(style.colors.text_secondary)
}

pub fn card(style: &PlatformStyle) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .rounded(style.metrics.card_radius)
        .border_1()
        .border_color(style.colors.card_border)
        .bg(style.colors.card_bg)
}

/// The line between the rows of a card.
pub fn divider(style: &PlatformStyle) -> Div {
    div()
        .flex_none()
        .h(px(1.))
        .mx(style.metrics.divider_inset)
        .bg(style.colors.row_divider)
}

/// Title of a list with an optional button.
pub fn heading(text: &'static str, button: Option<Button>, style: &PlatformStyle) -> Div {
    let Metrics {
        heading,
        heading_weight,
        heading_indent,
        heading_top,
        control_height,
        ..
    } = style.metrics;
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .mt(heading_top)
        .mb(px(8.))
        // the same without a button
        .h(control_height)
        .child(
            div()
                .pl(heading_indent)
                .text_size(heading)
                .font_weight(heading_weight)
                .child(text),
        )
        .children(button)
}

/// A card that takes as much of the available height as its rows need, and
/// scrolls if that is not enough.
pub fn scroll_list(
    id: &'static str,
    scroll: &ScrollHandle,
    rows: impl IntoIterator<Item = AnyElement>,
    min_height: Pixels,
    style: &PlatformStyle,
) -> Div {
    let rows = rows.into_iter().enumerate().map(|(i, row)| {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .when(i > 0, |this| this.child(divider(style)))
            .child(row)
    });
    card(style)
        .relative()
        .flex_shrink(1.)
        .min_h(min_height)
        .child(
            div()
                .id(id)
                .flex()
                .flex_col()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .children(rows),
        )
        .vertical_scrollbar(scroll)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

/// A problem that affects the whole app, shown on both tabs.
#[derive(IntoElement)]
pub struct Message {
    severity: Severity,
    title: SharedString,
    text: SharedString,
    details: Option<SharedString>,
    buttons: Vec<Button>,
    dismiss: Option<IconButton>,
}

impl Message {
    pub fn new(
        severity: Severity,
        title: impl Into<SharedString>,
        text: impl Into<SharedString>,
    ) -> Self {
        Self {
            severity,
            title: title.into(),
            text: text.into(),
            details: None,
            buttons: Vec::new(),
            dismiss: None,
        }
    }

    /// Technical text that is only useful for finding the cause.
    pub fn details(mut self, details: Option<SharedString>) -> Self {
        self.details = details;
        self
    }

    pub fn button(mut self, button: Button) -> Self {
        self.buttons.push(button);
        self
    }

    pub fn dismiss(mut self, button: IconButton) -> Self {
        self.dismiss = Some(button);
        self
    }
}

impl RenderOnce for Message {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let style = style(cx);
        let colors = style.colors;
        let (icon_size, gap) = match style.is_macos() {
            true => (px(26.), px(10.)),
            false => (px(20.), px(8.)),
        };
        let icon = match self.severity {
            Severity::Warning => warning_icon(icon_size, &style),
            // a circle looks larger than a triangle
            Severity::Error => error_icon(icon_size - px(2.), &style),
        };
        let text = match style.is_macos() {
            true => small_text(&style),
            false => div().line_height(px(19.)),
        };
        let (bg, border) = match (style.is_macos(), self.severity) {
            (true, _) => (colors.card_bg, colors.card_border),
            (false, Severity::Warning) => (colors.warning_message_bg, colors.warning_icon),
            (false, Severity::Error) => (colors.error_message_bg, colors.status_error),
        };
        let details = self.details.map(|details| {
            text_of_details(&style, cx)
                .id("message-details")
                .max_h(px(68.))
                .overflow_y_scroll()
                .child(details)
        });
        card(&style)
            .bg(bg)
            .border_color(border)
            .mb(px(14.))
            .px(if style.is_macos() { px(13.) } else { px(11.) })
            .py(px(11.))
            .gap(gap)
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(div().flex_none().w(icon_size).child(icon))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font_weight(style.metrics.heading_weight)
                                    .child(self.title),
                            )
                            .child(text.child(self.text))
                            .children(details),
                    )
                    .children(self.dismiss.map(|button| div().mt(px(-3.)).child(button))),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .children(self.buttons),
            )
    }
}

fn text_of_details(style: &PlatformStyle, cx: &App) -> Div {
    small_text(style).font_family(mono_font(cx))
}

pub fn mono_font(cx: &App) -> SharedString {
    use gpui_kit::component::ActiveTheme;

    cx.theme().mono_font_family.clone()
}
