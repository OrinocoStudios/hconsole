//! The look of the window: one dark palette shared by the iced widgets and
//! the terminal, plus the few container and button styles the view uses.

use iced::widget::{button, container, markdown, text_input};
use iced::{Background, Border, Color, Font, Theme, color};
use iced_term::blocks::{Ansi, NamedColor, Rgb};

pub const BG: Color = color!(0x111317);
pub const SURFACE: Color = color!(0x1a1d22);
pub const RAISED: Color = color!(0x23272e);
pub const LINE: Color = color!(0x2e333b);
pub const TEXT: Color = color!(0xe4e6ea);
pub const MUTED: Color = color!(0x8a919c);
pub const ACCENT: Color = color!(0x2bb5a6);
pub const AGENT: Color = color!(0xa48bf4);
pub const OK: Color = color!(0x4cc38a);
pub const WARN: Color = color!(0xe5b454);
pub const FAIL: Color = color!(0xec6a6a);

pub const MONO: Font = Font::with_name("Menlo");
pub const MONO_BOLD: Font = Font {
    weight: iced::font::Weight::Bold,
    ..MONO
};
pub const RADIUS: f32 = 8.0;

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
    let [black, red, green, yellow, blue, magenta, cyan, white] =
        [0, 1, 2, 3, 4, 5, 6, 7].map(|i| hex(ANSI[i]));
    let [
        b_black,
        b_red,
        b_green,
        b_yellow,
        b_blue,
        b_magenta,
        b_cyan,
        b_white,
    ] = [8, 9, 10, 11, 12, 13, 14, 15].map(|i| hex(ANSI[i]));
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
        bright_black: b_black,
        bright_red: b_red,
        bright_green: b_green,
        bright_yellow: b_yellow,
        bright_blue: b_blue,
        bright_magenta: b_magenta,
        bright_cyan: b_cyan,
        bright_white: b_white,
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

/// The window colour for a colour a command printed.
pub fn ansi(color: Ansi) -> Color {
    match color {
        Ansi::Spec(Rgb { r, g, b }) => Color::from_rgb8(r, g, b),
        Ansi::Indexed(i) => indexed(i),
        Ansi::Named(NamedColor::Background) => BG,
        Ansi::Named(NamedColor::DimForeground) => MUTED,
        Ansi::Named(named) => match named as usize {
            normal @ 0..16 => ANSI[normal],
            // DimBlack..=DimWhite: the normal colour, faded.
            dim @ 259..=266 => ANSI[dim - 259].scale_alpha(0.7),
            _ => TEXT,
        },
    }
}

/// xterm's 256 colours: the 16 ANSI ones, a 6x6x6 cube, then 24 greys.
fn indexed(i: u8) -> Color {
    let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
    match i {
        0..16 => ANSI[i as usize],
        16..232 => {
            let i = i - 16;
            Color::from_rgb8(level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        _ => {
            let grey = 8 + (i - 232) * 10;
            Color::from_rgb8(grey, grey, grey)
        }
    }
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

/// A tab: raised and underlined in the accent colour when it is the active one.
pub fn tab(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let hovered = matches!(status, button::Status::Hovered);
        button::Style {
            background: Some(Background::Color(if active || hovered {
                RAISED
            } else {
                SURFACE
            })),
            text_color: if active { TEXT } else { MUTED },
            border: border(if active { ACCENT } else { SURFACE }, 6.0),
            ..button::Style::default()
        }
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
            inline_code_font: MONO,
            code_block_font: MONO,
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
    fn a_dim_colour_is_its_normal_one_faded() {
        assert_eq!(ansi(Ansi::Named(NamedColor::DimRed)), FAIL.scale_alpha(0.7));
    }

    #[test]
    fn the_terminal_palette_uses_the_same_colours() {
        assert_eq!(terminal_palette().red, hex(FAIL));
        assert_eq!(terminal_palette().bright_white, "#ffffff");
    }
}
