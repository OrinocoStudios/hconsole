//! Window-wide shortcuts. They work even while the terminal has focus, so
//! the terminal must not also type them: see [`MASKED`].

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// ⌘I: the editor goes from terminal to agent and back.
    ToggleMode,
    /// ⌘T
    NewTab,
    /// ⌘W
    CloseTab,
    /// ⌘P
    Palette,
    /// ⌘J: show or hide the agent's cards.
    ToggleAgent,
    /// ⌘1 … ⌘9
    Tab(usize),
    Escape,
}

/// The ⌘ letters the terminal must swallow instead of typing.
pub const MASKED: [&str; 14] = [
    "i", "t", "w", "p", "j", "1", "2", "3", "4", "5", "6", "7", "8", "9",
];

pub fn shortcut(key: &Key, modifiers: Modifiers) -> Option<Shortcut> {
    match key {
        Key::Named(Named::Escape) if modifiers.is_empty() => Some(Shortcut::Escape),
        Key::Character(c)
            if modifiers.command()
                && !modifiers.control()
                && !modifiers.alt()
                && !modifiers.shift() =>
        {
            match c.to_ascii_lowercase().as_str() {
                "i" => Some(Shortcut::ToggleMode),
                "t" => Some(Shortcut::NewTab),
                "w" => Some(Shortcut::CloseTab),
                "p" => Some(Shortcut::Palette),
                "j" => Some(Shortcut::ToggleAgent),
                digit => match digit.parse::<usize>() {
                    Ok(n @ 1..=9) => Some(Shortcut::Tab(n - 1)),
                    _ => None,
                },
            }
        }
        _ => None,
    }
}

/// Whether `event` is one of the window's shortcuts, which a text field
/// must not see: macOS sends ⌘I with the text "i", and iced's text input
/// would type it.
pub fn is_shortcut(event: &iced::Event) -> bool {
    match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed { key, modifiers, .. }) => {
            !matches!(shortcut(key, *modifiers), None | Some(Shortcut::Escape))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use iced::keyboard::{Location, key::NativeCode, key::Physical};

    use super::*;

    fn press(key: Key, modifiers: Modifiers) -> iced::Event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            text: match &key {
                Key::Character(c) => Some(c.clone()),
                _ => None,
            },
            modified_key: key.clone(),
            key,
            physical_key: Physical::Unidentified(NativeCode::Unidentified),
            location: Location::Standard,
            modifiers,
            repeat: false,
        })
    }

    #[test]
    fn a_shortcut_press_is_kept_from_text_fields() {
        assert!(is_shortcut(&press(char("i"), Modifiers::COMMAND)));
    }

    #[test]
    fn typing_and_copy_paste_reach_text_fields() {
        assert!(!is_shortcut(&press(char("i"), Modifiers::empty())));
        assert!(!is_shortcut(&press(char("v"), Modifiers::COMMAND)));
    }

    #[test]
    fn escape_still_reaches_text_fields() {
        // It closes the palette, and a text field may use it too.
        assert!(!is_shortcut(&press(
            Key::Named(Named::Escape),
            Modifiers::empty()
        )));
    }

    fn char(c: &str) -> Key {
        Key::Character(c.into())
    }

    #[test]
    fn command_letters_map_to_shortcuts() {
        let cmd = Modifiers::COMMAND;
        assert_eq!(shortcut(&char("i"), cmd), Some(Shortcut::ToggleMode));
        assert_eq!(shortcut(&char("t"), cmd), Some(Shortcut::NewTab));
        assert_eq!(shortcut(&char("w"), cmd), Some(Shortcut::CloseTab));
        assert_eq!(shortcut(&char("p"), cmd), Some(Shortcut::Palette));
        assert_eq!(shortcut(&char("j"), cmd), Some(Shortcut::ToggleAgent));
    }

    #[test]
    fn caps_lock_or_shift_do_not_change_the_letter() {
        assert_eq!(
            shortcut(&char("I"), Modifiers::COMMAND),
            Some(Shortcut::ToggleMode)
        );
    }

    #[test]
    fn shift_command_is_not_a_shortcut() {
        // The terminal masks only plain ⌘ letters: with Shift it would type "I".
        assert_eq!(
            shortcut(&char("I"), Modifiers::COMMAND | Modifiers::SHIFT),
            None
        );
    }

    #[test]
    fn command_digits_pick_a_tab_from_zero() {
        assert_eq!(
            shortcut(&char("1"), Modifiers::COMMAND),
            Some(Shortcut::Tab(0))
        );
        assert_eq!(
            shortcut(&char("9"), Modifiers::COMMAND),
            Some(Shortcut::Tab(8))
        );
        assert_eq!(shortcut(&char("0"), Modifiers::COMMAND), None);
    }

    #[test]
    fn without_command_letters_belong_to_the_terminal() {
        // Ctrl+I is Tab in a terminal; a bare i is typing.
        assert_eq!(shortcut(&char("i"), Modifiers::CTRL), None);
        assert_eq!(shortcut(&char("i"), Modifiers::empty()), None);
    }

    #[test]
    fn other_command_keys_are_left_alone() {
        // ⌘C and ⌘V stay the terminal's copy and paste.
        assert_eq!(shortcut(&char("c"), Modifiers::COMMAND), None);
        assert_eq!(shortcut(&char("v"), Modifiers::COMMAND), None);
    }

    #[test]
    fn escape_is_reported_without_modifiers() {
        assert_eq!(
            shortcut(&Key::Named(Named::Escape), Modifiers::empty()),
            Some(Shortcut::Escape)
        );
    }

    #[test]
    fn every_masked_key_is_a_shortcut() {
        for key in MASKED {
            assert!(shortcut(&char(key), Modifiers::COMMAND).is_some(), "{key}");
        }
    }
}
