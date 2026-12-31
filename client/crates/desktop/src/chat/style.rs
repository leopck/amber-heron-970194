//! Style runs in 12 bytes each. Rows keep these instead of gpui `TextRun`s (about 150 bytes each), which keeps a
//! 10,000-turn conversation small; only the rows being drawn are turned into `TextRun`s, with the current theme.

use gpui::{Font, FontStyle, FontWeight, Hsla, StrikethroughStyle, TextRun, UnderlineStyle, px};

use crate::theme::Theme;

/// A colour named after its role, resolved against the theme when drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ink {
    Text,
    Text2,
    Muted,
    Accent,
    Ok,
    Warn,
    Err,
    Claude,
    Codex,
    DeepInfra,
    Gemini,
}

impl Ink {
    pub fn resolve(self, t: &Theme) -> Hsla {
        match self {
            Ink::Text => t.text,
            Ink::Text2 => t.text_2,
            Ink::Muted => t.muted,
            Ink::Accent => t.accent,
            Ink::Ok => t.ok,
            Ink::Warn => t.warn,
            Ink::Err => t.err,
            Ink::Claude => t.claude,
            Ink::Codex => t.codex,
            Ink::DeepInfra => t.deepinfra,
            Ink::Gemini => t.gemini,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Ui,
    Mono,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Normal,
    Semibold,
    Bold,
}

impl Weight {
    fn font_weight(self) -> FontWeight {
        match self {
            Weight::Normal => FontWeight::NORMAL,
            Weight::Semibold => FontWeight::SEMIBOLD,
            Weight::Bold => FontWeight::BOLD,
        }
    }
}

/// How a run of text looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RunStyle {
    pub face: Face,
    pub weight: Weight,
    pub italic: bool,
    pub ink: Ink,
    /// Inline `code` gets a background.
    pub code_background: bool,
    pub link: bool,
    pub strike: bool,
}

impl RunStyle {
    pub const fn plain(face: Face, weight: Weight, ink: Ink) -> Self {
        Self { face, weight, italic: false, ink, code_background: false, link: false, strike: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub len: u32,
    pub style: RunStyle,
}

fn font(style: &RunStyle, t: &Theme) -> Font {
    Font {
        family: match style.face {
            Face::Ui => t.font.clone(),
            Face::Mono => t.mono.clone(),
        },
        weight: style.weight.font_weight(),
        style: if style.italic { FontStyle::Italic } else { FontStyle::Normal },
        ..Font::default()
    }
}

/// The gpui runs for drawing `runs` with theme `t`.
pub fn text_runs(runs: &[Run], t: &Theme) -> Vec<TextRun> {
    runs.iter()
        .map(|run| {
            let s = &run.style;
            let color = s.ink.resolve(t);
            TextRun {
                len: run.len as usize,
                font: font(s, t),
                color,
                background_color: s.code_background.then_some(t.panel_3),
                underline: s.link.then_some(UnderlineStyle { thickness: px(1.), color: Some(color.opacity(0.45)), wavy: false }),
                strikethrough: s.strike.then_some(StrikethroughStyle { thickness: px(1.), color: Some(color) }),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Mode;

    #[test]
    fn a_run_stays_twelve_bytes_or_less() {
        assert!(std::mem::size_of::<Run>() <= 12);
    }

    #[test]
    fn colours_follow_the_theme() {
        let runs = [Run { len: 3, style: RunStyle::plain(Face::Ui, Weight::Normal, Ink::Text) }];
        let dark = text_runs(&runs, &Theme::new(Mode::Dark));
        let light = text_runs(&runs, &Theme::new(Mode::Light));
        assert_ne!(dark[0].color, light[0].color);
        assert_eq!(dark[0].len, 3);
    }
}
