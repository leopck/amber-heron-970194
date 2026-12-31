//! Colours and type sizes taken from `web/src/styles.css`, so the app looks like the website in light and dark.

use gpui::{App, Global, Hsla, Rgba, SharedString, WindowAppearance, rgb, rgba};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
}

impl Mode {
    pub fn from_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Mode::Light,
        }
    }
}

/// The CSS custom properties of the website (`--bg`, `--panel`, …) as gpui colours.
#[derive(Clone, Debug)]
pub struct Theme {
    pub bg: Hsla,
    pub bg_2: Hsla,
    pub panel_2: Hsla,
    pub panel_3: Hsla,
    pub border: Hsla,
    pub border_2: Hsla,
    pub text: Hsla,
    pub text_2: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub ok: Hsla,
    pub warn: Hsla,
    pub err: Hsla,
    pub err_soft: Hsla,
    pub selection: Hsla,
    pub claude: Hsla,
    pub codex: Hsla,
    pub deepinfra: Hsla,
    pub gemini: Hsla,
    pub font: SharedString,
    pub mono: SharedString,
}

impl Global for Theme {}

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn ca(hex_rgba: u32) -> Hsla {
    let color: Rgba = rgba(hex_rgba);
    color.into()
}

impl Theme {
    pub fn new(mode: Mode) -> Self {
        match mode {
            Mode::Dark => Self::dark(),
            Mode::Light => Self::light(),
        }
    }

    fn dark() -> Self {
        Self {
            bg: c(0x0b0c10),
            bg_2: c(0x0f1116),
            panel_2: c(0x191c24),
            panel_3: c(0x1f232d),
            border: c(0x252933),
            border_2: c(0x313643),
            text: c(0xe9eaf0),
            text_2: c(0xb4b8c5),
            muted: c(0x7d8394),
            accent: c(0x8b7bff),
            accent_soft: ca(0x8b7bff24),
            ok: c(0x34d399),
            warn: c(0xfbbf24),
            err: c(0xf87171),
            err_soft: ca(0xf871711f),
            selection: ca(0x8b7bff59),
            claude: c(0xe0875f),
            codex: c(0x34c79a),
            deepinfra: c(0x5b8cff),
            gemini: c(0xb78cff),
            font: ui_font(),
            mono: mono_font(),
        }
    }

    fn light() -> Self {
        Self {
            bg: c(0xf6f7fb),
            bg_2: c(0xeef0f6),
            panel_2: c(0xf7f8fb),
            panel_3: c(0xeef0f5),
            border: c(0xe3e6ee),
            border_2: c(0xd3d8e3),
            text: c(0x171923),
            text_2: c(0x3f4555),
            muted: c(0x6f7687),
            accent: c(0x6552f5),
            accent_soft: ca(0x6552f51a),
            ok: c(0x0f9f74),
            warn: c(0xb7791f),
            err: c(0xdc2626),
            err_soft: ca(0xdc26261f),
            selection: ca(0x6552f540),
            claude: c(0xc8643a),
            codex: c(0x0f9f74),
            deepinfra: c(0x2f5fd0),
            gemini: c(0x7a45d6),
            font: ui_font(),
            mono: mono_font(),
        }
    }

    /// Colour of a provider's name and icon, as `--claude`, `--codex`, … on the website.
    pub fn provider(&self, provider: &str) -> Hsla {
        match provider {
            "claude" => self.claude,
            "codex" => self.codex,
            "deepinfra" | "omp" => self.deepinfra,
            "gemini" => self.gemini,
            _ => self.accent,
        }
    }
}

fn ui_font() -> SharedString {
    if cfg!(target_os = "windows") { "Segoe UI".into() } else { ".SystemUIFont".into() }
}

fn mono_font() -> SharedString {
    if cfg!(target_os = "windows") { "Consolas".into() } else { "Menlo".into() }
}

pub fn theme(cx: &App) -> &Theme {
    cx.global::<Theme>()
}

/// Switches the app to `mode`: our colours and gpui-component's (inputs, menus), then redraws every window.
/// `gpui_component::init` must have run.
pub fn set_mode(mode: Mode, cx: &mut App) {
    let ours = Theme::new(mode);
    let component_mode = match mode {
        Mode::Light => gpui_component::ThemeMode::Light,
        Mode::Dark => gpui_component::ThemeMode::Dark,
    };
    gpui_component::Theme::change(component_mode, None, cx);
    gpui_component::Theme::update(cx, |c| {
        c.background = ours.bg;
        c.foreground = ours.text;
        c.border = ours.border_2;
        c.input = ours.border_2;
        c.ring = ours.accent;
        c.caret = ours.accent;
        c.selection = ours.selection;
        c.primary = ours.accent;
        c.primary_foreground = gpui::white();
        c.button_primary = ours.accent;
        c.button_primary_hover = ours.accent.opacity(0.9);
        c.button_primary_active = ours.accent.opacity(0.8);
        c.button_primary_foreground = gpui::white();
        c.muted_foreground = ours.muted;
        c.popover = ours.panel_2;
        c.popover_foreground = ours.text;
        c.font_family = ours.font.clone();
        c.font_size = gpui::px(size::BODY);
        c.mono_font_family = ours.mono.clone();
    });
    cx.set_global(ours);
    cx.refresh_windows();
}

/// Text sizes in pixels, from `.md` and friends in styles.css.
pub mod size {
    pub const BODY: f32 = 14.5;
    pub const BODY_LINE: f32 = 1.6;
    pub const CODE: f32 = 12.5;
    pub const CODE_LINE: f32 = 1.55;
    pub const SMALL: f32 = 12.0;
    pub const META: f32 = 11.5;
    pub const H1: f32 = 21.0;
    pub const H2: f32 = 18.0;
    pub const H3: f32 = 15.7;
    pub const TABLE: f32 = 13.0;
}
