//! The look of the window: one dark palette shared by the iced widgets and
//! the terminal, plus the few container and button styles the view uses.

use iced::widget::{button, container, text_input};
use iced::{Background, Border, Color, Font, Theme, color};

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
pub const RADIUS: f32 = 8.0;

pub fn theme() -> Theme {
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

/// The terminal's ANSI colours, in the same family as the window.
pub fn terminal_palette() -> iced_term::ColorPalette {
    let c = |s: &str| s.to_owned();
    iced_term::ColorPalette {
        foreground: c("#e4e6ea"),
        background: c("#111317"),
        black: c("#1a1d22"),
        red: c("#ec6a6a"),
        green: c("#4cc38a"),
        yellow: c("#e5b454"),
        blue: c("#5b9cf0"),
        magenta: c("#a48bf4"),
        cyan: c("#2bb5a6"),
        white: c("#c9ccd2"),
        bright_black: c("#5c636e"),
        bright_red: c("#f28b8b"),
        bright_green: c("#6fd6a3"),
        bright_yellow: c("#f0c974"),
        bright_blue: c("#7fb3f5"),
        bright_magenta: c("#bba6f7"),
        bright_cyan: c("#55cfc1"),
        bright_white: c("#ffffff"),
        bright_foreground: None,
        dim_foreground: c("#8a919c"),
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

fn border(color: Color, radius: f32) -> Border {
    Border {
        color,
        width: 1.0,
        radius: radius.into(),
    }
}

/// A strip such as the tab bar.
pub fn bar(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SURFACE)),
        border: Border {
            color: LINE,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    }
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
        background: Some(Background::Color(Color { a: 0.15, ..color })),
        border: border(Color { a: 0.5, ..color }, 6.0),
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
        selection: Color { a: 0.35, ..ACCENT },
    }
}
