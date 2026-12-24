//! Colors and sizes of the window, which follow the look of the system.
//!
//! The views read everything from here, so that one view tree fits all systems.

use gpui_kit::component::{Theme, ThemeMode, scroll::ScrollbarMode};
use gpui_kit::*;

/// Defines the colors once as `0xrrggbbaa` and once as used by the views.
macro_rules! colors {
    ($($name:ident,)*) => {
        struct Palette {
            $($name: u32,)*
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Colors {
            $(pub $name: Hsla,)*
        }

        impl From<&Palette> for Colors {
            fn from(palette: &Palette) -> Self {
                Self {
                    $($name: rgba(palette.$name).into(),)*
                }
            }
        }
    };
}

colors! {
    window_bg,
    titlebar_and_tab_strip_bg,
    card_bg,
    card_border,
    row_divider,
    text,
    text_secondary,
    text_placeholder,
    accent,
    button_bg,
    button_border,
    field_bg,
    field_border,
    delete_label_or_icon,
    status_connected,
    status_error,
    warning_icon,
    warning_icon_mark,
    control_outline_off,
    focus_ring,
    tint_bg,
    tint_text,
    arrangement_bg,
    arrangement_own_screen_bg,
    off_bg,
    off_text,
    segmented_bg,
    segmented_selected_bg,
    scrollbar_thumb,
    error_text,
    primary_button_bg,
    primary_button_text,
    primary_button_border,
    on_accent_text,
    warning_message_bg,
    error_message_bg,
}

const MACOS_LIGHT: Palette = Palette {
    window_bg: 0xf5f5_f5ff,
    titlebar_and_tab_strip_bg: 0xf5f5_f5ff,
    card_bg: 0xffff_ffff,
    card_border: 0x0000_0012,
    row_divider: 0x0000_0017,
    text: 0x0000_00d9,
    text_secondary: 0x0000_0094,
    text_placeholder: 0x0000_008f,
    accent: 0x0088_ffff,
    button_bg: 0xe9e9_e9ff,
    button_border: 0x0000_0000,
    field_bg: 0xffff_ffff,
    field_border: 0x0000_0029,
    delete_label_or_icon: 0xd002_1bff,
    status_connected: 0x34c7_59ff,
    status_error: 0xff38_3cff,
    warning_icon: 0xffcc_00ff,
    warning_icon_mark: 0x4a35_00ff,
    control_outline_off: 0x0000_0047,
    focus_ring: 0x0088_ff73,
    tint_bg: 0xcfe6_ffff,
    tint_text: 0x0b2a_47ff,
    arrangement_bg: 0xe7e8_eaff,
    arrangement_own_screen_bg: 0xffff_ffff,
    off_bg: 0xd2d3_d5ff,
    off_text: 0x4a4a_4aff,
    segmented_bg: 0xe4e4_e5ff,
    segmented_selected_bg: 0xffff_ffff,
    scrollbar_thumb: 0x0000_0059,
    error_text: 0xc800_1aff,
    primary_button_bg: 0x0088_ffff,
    primary_button_text: 0xffff_ffff,
    primary_button_border: 0x0000_0000,
    on_accent_text: 0xffff_ffff,
    warning_message_bg: 0xffff_ffff,
    error_message_bg: 0xffff_ffff,
};

const MACOS_DARK: Palette = Palette {
    window_bg: 0x2828_28ff,
    titlebar_and_tab_strip_bg: 0x2828_28ff,
    card_bg: 0x3333_33ff,
    card_border: 0xffff_ff0f,
    row_divider: 0xffff_ff1a,
    text: 0xffff_ffe0,
    text_secondary: 0xffff_ff9e,
    text_placeholder: 0xffff_ff94,
    accent: 0x0091_ffff,
    button_bg: 0x4a4a_4aff,
    button_border: 0x0000_0000,
    field_bg: 0x2424_24ff,
    field_border: 0xffff_ff2e,
    delete_label_or_icon: 0xff9a_96ff,
    status_connected: 0x30d1_58ff,
    status_error: 0xff42_45ff,
    warning_icon: 0xffd6_00ff,
    warning_icon_mark: 0x3a2c_00ff,
    control_outline_off: 0xffff_ff66,
    focus_ring: 0x0091_ff8c,
    tint_bg: 0x1544_6fff,
    tint_text: 0xe6f2_ffff,
    arrangement_bg: 0x1f1f_1fff,
    arrangement_own_screen_bg: 0x3d3d_3dff,
    off_bg: 0x4a4a_4aff,
    off_text: 0xd0d0_d0ff,
    segmented_bg: 0x3a3a_3aff,
    segmented_selected_bg: 0x6262_62ff,
    scrollbar_thumb: 0xffff_ff66,
    error_text: 0xff9a_96ff,
    primary_button_bg: 0x0091_ffff,
    primary_button_text: 0xffff_ffff,
    primary_button_border: 0x0000_0000,
    on_accent_text: 0xffff_ffff,
    warning_message_bg: 0x3333_33ff,
    error_message_bg: 0x3333_33ff,
};

const KDE_LIGHT: Palette = Palette {
    window_bg: 0xeff0_f1ff,
    titlebar_and_tab_strip_bg: 0xe3e5_e7ff,
    card_bg: 0xffff_ffff,
    card_border: 0xcdd0_d2ff,
    row_divider: 0xdfe1_e2ff,
    text: 0x2326_29ff,
    text_secondary: 0x5f6b_76ff,
    text_placeholder: 0x5f6b_76ff,
    accent: 0x3dae_e9ff,
    button_bg: 0xfcfc_fcff,
    button_border: 0xbfc2_c4ff,
    field_bg: 0xffff_ffff,
    field_border: 0xbfc2_c4ff,
    delete_label_or_icon: 0xda44_53ff,
    status_connected: 0x27ae_60ff,
    status_error: 0xda44_53ff,
    warning_icon: 0xf674_00ff,
    warning_icon_mark: 0xffff_ffff,
    control_outline_off: 0xa9ad_b0ff,
    focus_ring: 0x3dae_e9ff,
    tint_bg: 0xc5e7_f8ff,
    tint_text: 0x2326_29ff,
    arrangement_bg: 0xe3e5_e7ff,
    arrangement_own_screen_bg: 0xffff_ffff,
    off_bg: 0xcdd0_d2ff,
    off_text: 0x4348_4dff,
    segmented_bg: 0xe3e5_e7ff,
    segmented_selected_bg: 0xeff0_f1ff,
    scrollbar_thumb: 0xa9ad_b0ff,
    error_text: 0xb92c_3bff,
    primary_button_bg: 0xc5e7_f8ff,
    primary_button_text: 0x2326_29ff,
    primary_button_border: 0x3dae_e9ff,
    on_accent_text: 0x1020_2aff,
    warning_message_bg: 0xfbe6_d3ff,
    error_message_bg: 0xf9de_e1ff,
};

const KDE_DARK: Palette = Palette {
    window_bg: 0x2023_26ff,
    titlebar_and_tab_strip_bg: 0x272c_31ff,
    card_bg: 0x1416_18ff,
    card_border: 0x4347_4bff,
    row_divider: 0x3034_38ff,
    text: 0xfcfc_fcff,
    text_secondary: 0xa1a9_b1ff,
    text_placeholder: 0xa1a9_b1ff,
    accent: 0x3dae_e9ff,
    button_bg: 0x292c_30ff,
    button_border: 0x565a_5eff,
    field_bg: 0x1416_18ff,
    field_border: 0x565a_5eff,
    delete_label_or_icon: 0xda44_53ff,
    status_connected: 0x27ae_60ff,
    status_error: 0xda44_53ff,
    warning_icon: 0xf674_00ff,
    warning_icon_mark: 0xffff_ffff,
    control_outline_off: 0x7075_7aff,
    focus_ring: 0x3dae_e9ff,
    tint_bg: 0x1e57_74ff,
    tint_text: 0xfcfc_fcff,
    arrangement_bg: 0x1416_18ff,
    arrangement_own_screen_bg: 0x3136_3bff,
    off_bg: 0x3a3f_44ff,
    off_text: 0xc3c9_ceff,
    segmented_bg: 0x272c_31ff,
    segmented_selected_bg: 0x2023_26ff,
    scrollbar_thumb: 0x7075_7aff,
    error_text: 0xf280_8cff,
    primary_button_bg: 0x1e57_74ff,
    primary_button_text: 0xfcfc_fcff,
    primary_button_border: 0x3dae_e9ff,
    on_accent_text: 0x1020_2aff,
    warning_message_bg: 0x4630_1eff,
    error_message_bg: 0x3c24_29ff,
};

/// Whose look is used. Usually that of the system the app was built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Kde,
}

impl Platform {
    fn current() -> Self {
        // to check the other look without the other system
        #[cfg(feature = "driver")]
        match std::env::var("LAN_MOUSE_TEST_STYLE").as_deref() {
            Ok("kde") => return Self::Kde,
            Ok("macos") => return Self::MacOs,
            _ => {}
        }
        match cfg!(target_os = "macos") {
            true => Self::MacOs,
            false => Self::Kde,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub text: Pixels,
    pub line: Pixels,
    pub heading: Pixels,
    pub heading_weight: FontWeight,
    pub heading_indent: Pixels,
    /// buttons and text fields
    pub control_height: Pixels,
    pub button_padding: Pixels,
    pub control_radius: Pixels,
    pub card_radius: Pixels,
    /// of the lines between rows
    pub divider_inset: Pixels,
    /// above the content
    pub content_top: Pixels,
    /// next to and below the content
    pub content_padding: Pixels,
    pub heading_top: Pixels,
    pub title_area_height: Pixels,
    pub device_row_height: Pixels,
    /// between the settings of a device
    pub field_gap: Pixels,
    /// above and below the content of other rows
    pub row_padding: Pixels,
    pub switch: Size<Pixels>,
    pub switch_thumb: Size<Pixels>,
    pub switch_inset: Pixels,
    pub radio: Pixels,
    pub tile_radius: Pixels,
    pub focus_ring: Pixels,
    pub window: Size<Pixels>,
    pub min_window: Size<Pixels>,
}

const MACOS: Metrics = Metrics {
    text: px(13.),
    line: px(18.),
    heading: px(13.),
    heading_weight: FontWeight::SEMIBOLD,
    heading_indent: px(12.),
    control_height: px(24.),
    button_padding: px(11.),
    control_radius: px(6.),
    card_radius: px(10.),
    divider_inset: px(12.),
    content_top: px(4.),
    content_padding: px(20.),
    heading_top: px(16.),
    title_area_height: px(50.),
    device_row_height: px(46.),
    field_gap: px(9.),
    row_padding: px(9.),
    switch: size(px(40.), px(18.)),
    switch_thumb: size(px(23.), px(14.)),
    switch_inset: px(2.),
    radio: px(16.),
    tile_radius: px(4.),
    focus_ring: px(3.),
    window: size(px(560.), px(680.)),
    min_window: size(px(560.), px(560.)),
};

/// The title bar, about 30 px, is drawn by KWin and not part of the window.
const KDE: Metrics = Metrics {
    text: px(13.33),
    line: px(18.),
    heading: px(14.6),
    heading_weight: FontWeight::BOLD,
    heading_indent: px(0.),
    control_height: px(32.),
    button_padding: px(10.),
    control_radius: px(5.),
    card_radius: px(5.),
    divider_inset: px(0.),
    content_top: px(14.),
    content_padding: px(18.),
    heading_top: px(14.),
    title_area_height: px(40.),
    device_row_height: px(50.),
    field_gap: px(7.),
    row_padding: px(10.),
    switch: size(px(38.), px(20.)),
    switch_thumb: size(px(20.), px(20.)),
    switch_inset: px(0.),
    radio: px(20.),
    tile_radius: px(3.),
    focus_ring: px(2.),
    window: size(px(560.), px(650.)),
    min_window: size(px(560.), px(530.)),
};

/// What the system reports, `None` if unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SystemColors {
    pub accent: Option<Rgba>,
    pub window_bg: Option<Rgba>,
    pub text: Option<Rgba>,
    pub text_secondary: Option<Rgba>,
    pub separator: Option<Rgba>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformStyle {
    pub platform: Platform,
    pub dark: bool,
    pub colors: Colors,
    pub metrics: Metrics,
}

impl Global for PlatformStyle {}

/// The accent color of the desktop, which arrives asynchronously.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct DesktopAccent(Option<Rgba>);

#[cfg(target_os = "linux")]
impl Global for DesktopAccent {}

impl PlatformStyle {
    fn new(platform: Platform, dark: bool, system: SystemColors) -> Self {
        let palette = match (platform, dark) {
            (Platform::MacOs, false) => &MACOS_LIGHT,
            (Platform::MacOs, true) => &MACOS_DARK,
            (Platform::Kde, false) => &KDE_LIGHT,
            (Platform::Kde, true) => &KDE_DARK,
        };
        let mut style = Self {
            platform,
            dark,
            colors: palette.into(),
            metrics: match platform {
                Platform::MacOs => MACOS,
                Platform::Kde => KDE,
            },
        };
        let colors = &mut style.colors;
        if let Some(color) = system.window_bg {
            colors.window_bg = color.into();
            colors.titlebar_and_tab_strip_bg = color.into();
        }
        for (color, system) in [
            (&mut colors.text, system.text),
            (&mut colors.text_secondary, system.text_secondary),
            (&mut colors.row_divider, system.separator),
        ] {
            if let Some(system) = system {
                *color = system.into();
            }
        }
        if let Some(accent) = system.accent {
            // the palette was tuned by hand for its own accent
            if !is_similar(accent, rgba(palette.accent)) {
                style.set_accent(accent);
            }
        }
        style
    }

    /// Derives everything that depends on the accent color.
    fn set_accent(&mut self, accent: Rgba) {
        let Self {
            platform,
            dark,
            colors,
            ..
        } = self;
        let amount = match (platform, *dark) {
            (_, true) => 0.45,
            (Platform::MacOs, false) => 0.2,
            (Platform::Kde, false) => 0.3,
        };
        let tint = mix(colors.card_bg.into(), accent, amount);
        let tint_text = text_on(tint, 4.5);
        // macOS keeps white text on its accent colors, except on very light ones
        let on_accent = text_on(accent, if self.is_macos() { 2.5 } else { 4.5 });
        let colors = &mut self.colors;
        colors.accent = accent.into();
        colors.focus_ring = accent.alpha(colors.focus_ring.a).into();
        colors.tint_bg = tint.into();
        colors.tint_text = tint_text;
        colors.on_accent_text = on_accent;
        match self.platform {
            Platform::MacOs => {
                colors.primary_button_bg = accent.into();
                colors.primary_button_text = on_accent;
            }
            Platform::Kde => {
                colors.primary_button_bg = tint.into();
                colors.primary_button_text = tint_text;
                colors.primary_button_border = accent.into();
            }
        }
    }

    pub fn is_macos(&self) -> bool {
        self.platform == Platform::MacOs
    }

    /// Shown around the control that has the keyboard focus.
    pub fn focus_ring(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow::new(px(0.), px(0.), self.colors.focus_ring)
                .spread_radius(self.metrics.focus_ring),
        ]
    }
}

fn is_similar(a: Rgba, b: Rgba) -> bool {
    [(a.r, b.r), (a.g, b.g), (a.b, b.b)]
        .iter()
        .all(|(a, b)| (a - b).abs() < 0.02)
}

fn mix(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    let mix = |from: f32, to: f32| from + (to - from) * amount;
    Rgba {
        r: mix(from.r, to.r),
        g: mix(from.g, to.g),
        b: mix(from.b, to.b),
        a: 1.,
    }
}

/// Contrast ratio as defined by WCAG 2.
fn contrast(a: Rgba, b: Rgba) -> f32 {
    let luminance = |color: Rgba| {
        let linear = |c: f32| match c <= 0.04045 {
            true => c / 12.92,
            false => ((c + 0.055) / 1.055).powf(2.4),
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// White if its contrast is at least `minimum`, otherwise the better one of
/// black and white.
fn text_on(background: Rgba, minimum: f32) -> Hsla {
    let white = contrast(background, rgb(0xffffff));
    match white >= minimum || white >= contrast(background, rgb(0x000000)) {
        true => gpui_kit::white(),
        false => gpui_kit::black(),
    }
}

/// Style for the current settings of the system.
pub fn style(cx: &App) -> PlatformStyle {
    *cx.global::<PlatformStyle>()
}

fn system_colors(platform: Platform, dark: bool, cx: &App) -> SystemColors {
    #[cfg(feature = "driver")]
    if let Ok(accent) = std::env::var("LAN_MOUSE_TEST_ACCENT") {
        return SystemColors {
            accent: Rgba::try_from(accent.as_str()).ok(),
            ..Default::default()
        };
    }
    #[cfg(target_os = "macos")]
    if platform == Platform::MacOs {
        return crate::macos_colors::read(dark);
    }
    #[cfg(target_os = "linux")]
    if platform == Platform::Kde {
        return SystemColors {
            accent: cx.try_global::<DesktopAccent>().and_then(|a| a.0),
            ..Default::default()
        };
    }
    let _ = (platform, dark, cx);
    SystemColors::default()
}

fn update(dark: bool, cx: &mut App) {
    let platform = Platform::current();
    let style = PlatformStyle::new(platform, dark, system_colors(platform, dark, cx));
    if cx.try_global::<PlatformStyle>() == Some(&style) {
        return;
    }
    cx.set_global(style);
    // text fields, scroll bars and tooltips come from the component library
    let mode = match dark {
        true => ThemeMode::Dark,
        false => ThemeMode::Light,
    };
    Theme::change(mode, None, cx);
    let PlatformStyle {
        colors, metrics, ..
    } = style;
    Theme::update(cx, |theme| {
        theme.background = colors.window_bg;
        theme.foreground = colors.text;
        theme.muted_foreground = colors.text_placeholder;
        theme.border = colors.card_border;
        theme.ring = colors.accent;
        theme.caret = colors.text;
        theme.selection = colors.accent.opacity(0.35);
        theme.popover = colors.card_bg.blend(colors.button_bg);
        theme.popover_foreground = colors.text;
        theme.scrollbar = transparent_black();
        theme.scrollbar_thumb = colors.scrollbar_thumb;
        theme.scrollbar_thumb_hover = colors.scrollbar_thumb;
        theme.radius = metrics.control_radius;
        // macOS has a setting for it, which is the default here
        if platform == Platform::Kde {
            theme.scrollbar_mode = ScrollbarMode::Always;
        }
    });
    cx.refresh_windows();
}

/// Applies the current appearance of the window.
pub fn sync(window: &Window, cx: &mut App) {
    update(is_dark(window.appearance()), cx);
}

fn is_dark(appearance: WindowAppearance) -> bool {
    #[cfg(feature = "driver")]
    if let Ok(appearance) = std::env::var("LAN_MOUSE_TEST_APPEARANCE") {
        return appearance == "dark";
    }
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Call once, before the first window is opened. From then on, the style also
/// follows changes of the accent color.
pub fn init(cx: &mut App) {
    update(is_dark(cx.window_appearance()), cx);
    #[cfg(target_os = "macos")]
    {
        use futures::StreamExt;

        let mut changes = crate::macos_colors::watch();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                cx.update(|cx| update(style(cx).dark, cx));
            }
        })
        .detach();
    }
    #[cfg(target_os = "linux")]
    cx.spawn(async move |cx| {
        if let Err(e) = watch_accent(cx).await {
            log::info!("could not read the accent color: {e}");
        }
    })
    .detach();
}

/// Runs until the settings portal is gone.
#[cfg(target_os = "linux")]
async fn watch_accent(cx: &mut AsyncApp) -> Result<(), ashpd::Error> {
    use ashpd::desktop::{Color, settings::Settings};
    use futures::StreamExt;

    // everything else means that there is no accent color
    let parse = |color: Color| {
        let [r, g, b] = [color.red(), color.green(), color.blue()];
        let valid = [r, g, b].iter().all(|c| (0. ..=1.).contains(c));
        valid.then_some(Rgba {
            r: r as f32,
            g: g as f32,
            b: b as f32,
            a: 1.,
        })
    };
    let set = |accent, cx: &mut AsyncApp| {
        log::debug!("accent color: {accent:?}");
        cx.update(|cx| {
            cx.set_global(DesktopAccent(accent));
            update(style(cx).dark, cx);
        });
    };
    let settings = Settings::new().await?;
    let mut changes = std::pin::pin!(settings.receive_accent_color_changed().await?);
    set(settings.accent_color().await.ok().and_then(parse), cx);
    while let Some(color) = changes.next().await {
        set(parse(color), cx);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    // not a glob: `gpui_kit::test` would replace the standard `#[test]`
    use super::{Colors, KDE_LIGHT, MACOS_LIGHT, Platform, PlatformStyle, SystemColors, contrast};
    use gpui_kit::{black, rgb, white};

    fn style(platform: Platform, dark: bool, accent: u32) -> PlatformStyle {
        let system = SystemColors {
            accent: Some(rgb(accent)),
            ..Default::default()
        };
        PlatformStyle::new(platform, dark, system)
    }

    #[test]
    fn the_default_accent_keeps_the_palette() {
        let colors = style(Platform::MacOs, false, 0x0088ff).colors;
        assert_eq!(colors, Colors::from(&MACOS_LIGHT));
        let colors = style(Platform::Kde, false, 0x3daee9).colors;
        assert_eq!(colors, Colors::from(&KDE_LIGHT));
    }

    #[test]
    fn related_colors_follow_the_accent() {
        for platform in [Platform::MacOs, Platform::Kde] {
            for dark in [false, true] {
                let default = PlatformStyle::new(platform, dark, Default::default()).colors;
                let colors = style(platform, dark, 0xf7821b).colors;
                assert_eq!(colors.accent, rgb(0xf7821b).into());
                assert_ne!(colors.tint_bg, default.tint_bg);
                assert_ne!(colors.primary_button_bg, default.primary_button_bg);
                assert_eq!(colors.focus_ring.a, default.focus_ring.a);
                assert_eq!(colors.text, default.text);
                let tint = contrast(colors.tint_bg.into(), colors.tint_text.into());
                assert!(tint >= 4.5, "{platform:?} dark: {dark}, {tint}");
            }
        }
    }

    #[test]
    fn text_is_readable_on_the_accent() {
        let on = |platform, accent| style(platform, false, accent).colors.on_accent_text;
        assert_eq!(on(Platform::MacOs, 0xf7821b), white());
        assert_eq!(on(Platform::MacOs, 0xffc600), black());
        assert_eq!(on(Platform::Kde, 0xf7821b), black());
        assert_eq!(on(Platform::Kde, 0x9141ac), white());
    }
}
