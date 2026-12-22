//! The look of the window: one dark palette shared by the iced widgets and
//! the terminal, plus the few container and button styles the view uses.

use iced::widget::{button, container, markdown, rule, text_editor, text_input};
use iced::{Background, Border, Color, Font, Theme, color};
use std::sync::LazyLock;

use iced_term::blocks::Ansi;
#[cfg(test)]
use iced_term::blocks::{NamedColor, Rgb};

// Warp's dark greys: the body, the bars around it, a lifted surface.
pub const BG: Color = color!(0x292929);
pub const SURFACE: Color = color!(0x212121);
pub const RAISED: Color = color!(0x333333);
pub const LINE: Color = color!(0x3d3d3d);
pub const TEXT: Color = color!(0xe8e8e8);
pub const MUTED: Color = color!(0x9a9a9a);
pub const ACCENT: Color = color!(0x3ea8f0);
/// Warp's tab sidebar, a shade lighter than the body, and its picked tab.
pub const SIDEBAR: Color = color!(0x303030);
pub const PICKED: Color = color!(0x4e4e4e);
pub const AGENT: Color = color!(0xa48bf4);
pub const OK: Color = color!(0x4cc38a);
pub const WARN: Color = color!(0xe5b454);
pub const FAIL: Color = color!(0xec6a6a);

pub const RADIUS: f32 = 6.0;

/// The configured font and size, set once at start.
static LOOK: std::sync::OnceLock<(Font, f32)> = std::sync::OnceLock::new();

/// Sets the font every terminal, block and editor uses; later calls are ignored.
pub fn set_font(family: &str, size: f32) {
    // A font names its family with a 'static str: leaked once, at start.
    let family: &'static str = Box::leak(family.to_owned().into_boxed_str());
    let _ = LOOK.set((Font::with_name(family), size));
}

fn look() -> (Font, f32) {
    *LOOK.get_or_init(|| (Font::with_name(config::DEFAULT_FONT), 13.0))
}

pub fn mono() -> Font {
    look().0
}

pub fn mono_bold() -> Font {
    Font {
        weight: iced::font::Weight::Bold,
        ..mono()
    }
}

/// The terminal's text size; the rest of the window scales from it.
pub fn size() -> f32 {
    look().1
}

/// Smaller text (headers, hints), kept readable.
pub fn small() -> f32 {
    (size() - 2.0).max(9.0)
}

/// Built once: iced asks for the theme after every update.
pub fn theme() -> Theme {
    static THEME: std::sync::LazyLock<Theme> = std::sync::LazyLock::new(build_theme);
    THEME.clone()
}

fn build_theme() -> Theme {
    Theme::custom(
        "orinoco",
        iced::theme::Palette {
            background: BG,
            text: TEXT,
            primary: ACCENT,
            success: OK,
            warning: WARN,
            danger: FAIL,
        },
    )
}

/// The 16 ANSI colours: normal then bright, the window's own where it has one.
pub const ANSI: [Color; 16] = [
    SURFACE,
    FAIL,
    OK,
    WARN,
    color!(0x5b9cf0),
    AGENT,
    ACCENT,
    color!(0xc9ccd2),
    color!(0x5c636e),
    color!(0xf28b8b),
    color!(0x6fd6a3),
    color!(0xf0c974),
    color!(0x7fb3f5),
    color!(0xbba6f7),
    color!(0x55cfc1),
    color!(0xffffff),
];

/// The terminal's colours: [`ANSI`] plus the dim ones only it needs.
pub fn terminal_palette() -> iced_term::ColorPalette {
    let c = |s: &str| s.to_owned();
    let [
        black,
        red,
        green,
        yellow,
        blue,
        magenta,
        cyan,
        white,
        bright_black,
        bright_red,
        bright_green,
        bright_yellow,
        bright_blue,
        bright_magenta,
        bright_cyan,
        bright_white,
    ] = ANSI.map(hex);
    iced_term::ColorPalette {
        foreground: hex(TEXT),
        background: hex(BG),
        black,
        red,
        green,
        yellow,
        blue,
        magenta,
        cyan,
        white,
        bright_black,
        bright_red,
        bright_green,
        bright_yellow,
        bright_blue,
        bright_magenta,
        bright_cyan,
        bright_white,
        bright_foreground: None,
        dim_foreground: hex(MUTED),
        dim_black: c("#14161a"),
        dim_red: c("#a84c4c"),
        dim_green: c("#368a62"),
        dim_yellow: c("#a3803b"),
        dim_blue: c("#406fab"),
        dim_magenta: c("#7563ad"),
        dim_cyan: c("#1f8076"),
        dim_white: c("#8f9298"),
    }
}

/// The live terminal's theme: block cards colour output the same way.
static TERMINAL: LazyLock<iced_term::Theme> = LazyLock::new(|| {
    iced_term::Theme::new(iced_term::settings::ThemeSettings::new(Box::new(
        terminal_palette(),
    )))
});

/// The window colour for a colour a command printed.
pub fn ansi(color: Ansi) -> Color {
    TERMINAL.get_color(color)
}

fn hex(color: Color) -> String {
    let [r, g, b, _] = color.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn border(color: Color, radius: f32) -> Border {
    Border {
        color,
        width: 1.0,
        radius: radius.into(),
    }
}

/// A strip such as the tab bar.
pub fn bar(_: &Theme) -> container::Style {
    container::background(SURFACE)
}

/// A rounded box: agent cards, the editor, the palette.
pub fn card(accent: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(SURFACE)),
        border: border(accent, RADIUS),
        text_color: Some(TEXT),
        ..container::Style::default()
    }
}

/// A small coloured label, such as the editor's mode or a tool's status.
pub fn chip(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color.scale_alpha(0.15))),
        border: border(color.scale_alpha(0.5), 6.0),
        text_color: Some(color),
        ..container::Style::default()
    }
}

/// The tab sidebar on the left.
pub fn sidebar(_: &Theme) -> container::Style {
    container::background(SIDEBAR)
}

/// A tab in the sidebar: the picked one lifted, the rest flat until hovered.
pub fn tab(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        let background = if active {
            Some(PICKED)
        } else {
            hovered.then_some(LINE)
        };
        button::Style {
            background: background.map(Background::Color),
            text_color: if active { TEXT } else { MUTED },
            border: border(Color::TRANSPARENT, 6.0),
            ..button::Style::default()
        }
    }
}

/// A command's row in the flow: flat on the body, tinted red when it failed.
pub fn block(failed: bool) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: failed.then_some(Background::Color(FAIL.scale_alpha(0.07))),
        text_color: Some(TEXT),
        ..container::Style::default()
    }
}

/// The thin line between blocks and above the editor.
pub fn hairline(_: &Theme) -> rule::Style {
    rule::Style {
        color: LINE,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

/// A small raised box over the content, such as a block's actions on hover.
pub fn floating(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(RAISED)),
        border: border(LINE, RADIUS),
        text_color: Some(TEXT),
        ..container::Style::default()
    }
}

/// A quiet button that only shows its background on hover.
pub fn ghost(color: Color) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| button::Style {
        background: matches!(status, button::Status::Hovered | button::Status::Pressed)
            .then_some(Background::Color(RAISED)),
        text_color: color,
        border: border(Color::TRANSPARENT, 6.0),
        ..button::Style::default()
    }
}

/// The editor's text field: no box of its own, the card around it is the box.
pub fn bare_input(_: &Theme, _: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: border(Color::TRANSPARENT, 0.0),
        icon: MUTED,
        placeholder: MUTED,
        value: TEXT,
        selection: ACCENT.scale_alpha(0.35),
    }
}

/// The editor: like [`bare_input`], for the multi-line field.
pub fn bare_editor(_: &Theme, _: text_editor::Status) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: border(Color::TRANSPARENT, 0.0),
        placeholder: MUTED,
        value: TEXT,
        selection: ACCENT.scale_alpha(0.35),
    }
}

/// How agent replies are drawn: the window's text size and colours, code in
/// the terminal's font.
pub fn reply() -> markdown::Settings {
    let mut settings = markdown::Settings::with_text_size(
        14,
        markdown::Style {
            font: Font::default(),
            inline_code_highlight: markdown::Highlight {
                background: Background::Color(RAISED),
                border: border(LINE, 4.0),
            },
            inline_code_padding: iced::Padding::from([0, 3]),
            inline_code_color: TEXT,
            inline_code_font: mono(),
            code_block_font: mono(),
            link_color: ACCENT,
        },
    );
    settings.h1_size = 18.0.into();
    settings.h2_size = 16.0.into();
    settings.h3_size = 15.0.into();
    settings.h4_size = 14.0.into();
    settings.code_size = 13.0.into();
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_and_indexed_colours_share_the_palette() {
        assert_eq!(ansi(Ansi::Named(NamedColor::Red)), FAIL);
        assert_eq!(ansi(Ansi::Indexed(1)), FAIL);
        assert_eq!(ansi(Ansi::Named(NamedColor::Foreground)), TEXT);
    }

    #[test]
    fn the_256_colours_follow_xterm() {
        assert_eq!(ansi(Ansi::Indexed(196)), Color::from_rgb8(255, 0, 0));
        assert_eq!(ansi(Ansi::Indexed(244)), Color::from_rgb8(128, 128, 128));
        let rgb = Ansi::Spec(Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(ansi(rgb), Color::from_rgb8(1, 2, 3));
    }

    #[test]
    fn a_dim_colour_matches_the_live_terminal() {
        assert_eq!(ansi(Ansi::Named(NamedColor::DimRed)), color!(0xa84c4c));
    }

    #[test]
    fn the_terminal_palette_uses_the_same_colours() {
        assert_eq!(terminal_palette().red, hex(FAIL));
        assert_eq!(terminal_palette().bright_white, "#ffffff");
    }
}
