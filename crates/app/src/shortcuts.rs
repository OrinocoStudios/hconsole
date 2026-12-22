//! Window-wide ⌘ shortcuts. [`crate::guard`] catches them before any widget,
//! so neither the terminal nor a text field types them.

use iced::keyboard::key::Physical;
use iced::keyboard::{Key, Modifiers};

use crate::action::Action;

/// The action for ⌘`key`, if any. The key is read by its Latin letter, so
/// shortcuts also work on other keyboard layouts; ⌘C and ⌘V stay with the
/// widgets.
pub fn shortcut(key: &Key, physical: Physical, modifiers: Modifiers) -> Option<Action> {
    if modifiers != Modifiers::COMMAND {
        return None;
    }
    match key.to_latin(physical)?.to_ascii_lowercase() {
        'i' => Some(Action::ToggleMode),
        't' => Some(Action::NewTab),
        'w' => Some(Action::CloseTab),
        'p' => Some(Action::Palette),
        'j' => Some(Action::ToggleAgent),
        'e' => Some(Action::ShowTerminal),
        'k' => Some(Action::Clear),
        'g' => Some(Action::TabMenu),
        'u' => Some(Action::Accounts),
        'y' => Some(Action::Past),
        digit @ '1'..='9' => Some(Action::Tab(digit as usize - '1' as usize)),
        _ => None,
    }
}

/// The action a key press event stands for.
pub fn from_event(event: &iced::Event) -> Option<Action> {
    match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            ..
        }) => shortcut(key, *physical_key, *modifiers),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use iced::keyboard::Location;
    use iced::keyboard::key::NativeCode;

    use super::*;

    fn char(c: &str) -> Key {
        Key::Character(c.into())
    }

    fn cmd(c: &str) -> Option<Action> {
        shortcut(
            &char(c),
            Physical::Unidentified(NativeCode::Unidentified),
            Modifiers::COMMAND,
        )
    }

    #[test]
    fn command_letters_map_to_actions() {
        assert_eq!(cmd("i"), Some(Action::ToggleMode));
        assert_eq!(cmd("t"), Some(Action::NewTab));
        assert_eq!(cmd("w"), Some(Action::CloseTab));
        assert_eq!(cmd("p"), Some(Action::Palette));
        assert_eq!(cmd("j"), Some(Action::ToggleAgent));
        assert_eq!(cmd("e"), Some(Action::ShowTerminal));
        assert_eq!(cmd("k"), Some(Action::Clear));
        assert_eq!(cmd("u"), Some(Action::Accounts));
        assert_eq!(cmd("y"), Some(Action::Past));
    }

    #[test]
    fn caps_lock_does_not_change_the_letter() {
        assert_eq!(cmd("I"), Some(Action::ToggleMode));
    }

    #[test]
    fn command_digits_pick_a_tab_from_zero() {
        assert_eq!(cmd("1"), Some(Action::Tab(0)));
        assert_eq!(cmd("9"), Some(Action::Tab(8)));
        assert_eq!(cmd("0"), None);
    }

    #[test]
    fn other_modifiers_belong_to_the_widgets() {
        let unknown = Physical::Unidentified(NativeCode::Unidentified);
        // Ctrl+I is Tab in a terminal, a bare i is typing, ⇧⌘I is not ours.
        for modifiers in [
            Modifiers::CTRL,
            Modifiers::empty(),
            Modifiers::COMMAND | Modifiers::SHIFT,
        ] {
            assert_eq!(
                shortcut(&char("i"), unknown, modifiers),
                None,
                "{modifiers:?}"
            );
        }
    }

    #[test]
    fn copy_and_paste_are_left_alone() {
        assert_eq!(cmd("c"), None);
        assert_eq!(cmd("v"), None);
    }

    #[test]
    fn a_key_press_event_carries_its_action() {
        let event = iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: char("t"),
            modified_key: char("t"),
            physical_key: Physical::Unidentified(NativeCode::Unidentified),
            location: Location::Standard,
            modifiers: Modifiers::COMMAND,
            text: Some("t".into()),
            repeat: false,
        });
        assert_eq!(from_event(&event), Some(Action::NewTab));
    }
}
