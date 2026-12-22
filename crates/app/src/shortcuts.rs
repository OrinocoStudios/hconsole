//! Window-wide shortcuts: ⌘ on a Mac; elsewhere Ctrl+Shift, since the shell
//! needs plain Ctrl, and Alt for the tab digits. [`crate::guard`] catches them before any widget,
//! so neither the terminal nor a text field types them.

use iced::keyboard::key::Physical;
use iced::keyboard::{Key, Modifiers};

use crate::action::Action;

const MAC: bool = cfg!(target_os = "macos");

/// `text` with its ⌘ keys named as this system has them: `⌘P` is
/// `Ctrl+Shift+P` and `⌘1` is `Alt+1` outside a Mac.
pub fn keys(text: &str) -> String {
    keys_on(MAC, text)
}

fn keys_on(mac: bool, text: &str) -> String {
    if mac {
        return text.to_owned();
    }
    let mut parts = text.split('⌘');
    let mut named = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let digit = part.starts_with(|c: char| c.is_ascii_digit());
        named.push_str(if digit { "Alt+" } else { "Ctrl+Shift+" });
        named.push_str(part);
    }
    named
}

/// The action for a shortcut of this system, if any. The key is read by its Latin letter, so
/// shortcuts also work on other keyboard layouts; ⌘C and ⌘V stay with the
/// widgets.
pub fn shortcut(key: &Key, physical: Physical, modifiers: Modifiers) -> Option<Action> {
    shortcut_on(MAC, key, physical, modifiers)
}

fn shortcut_on(mac: bool, key: &Key, physical: Physical, modifiers: Modifiers) -> Option<Action> {
    let key = key.to_latin(physical)?.to_ascii_lowercase();
    let wanted = match (mac, key.is_ascii_digit()) {
        (true, _) => Modifiers::LOGO,
        (false, true) => Modifiers::ALT,
        (false, false) => Modifiers::CTRL | Modifiers::SHIFT,
    };
    if modifiers != wanted {
        return None;
    }
    match key {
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
        on(true, c, Modifiers::LOGO)
    }

    fn on(mac: bool, c: &str, modifiers: Modifiers) -> Option<Action> {
        let unknown = Physical::Unidentified(NativeCode::Unidentified);
        shortcut_on(mac, &char(c), unknown, modifiers)
    }

    #[test]
    fn outside_a_mac_plain_ctrl_is_left_to_the_shell() {
        let both = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(on(false, "K", both), Some(Action::Clear));
        assert_eq!(on(false, "2", Modifiers::ALT), Some(Action::Tab(1)));
        for key in ["k", "w", "u", "e", "p", "y"] {
            assert_eq!(on(false, key, Modifiers::CTRL), None, "{key}");
        }
        assert_eq!(on(false, "K", Modifiers::LOGO), None);
        assert_eq!(on(false, "C", both), None, "copy stays with the widgets");
    }

    #[test]
    fn keys_are_named_as_the_system_has_them() {
        assert_eq!(keys_on(true, "⌘T  ⌘W"), "⌘T  ⌘W");
        assert_eq!(keys_on(false, "⌘P or ⌘1-9"), "Ctrl+Shift+P or Alt+1-9");
        assert_eq!(keys_on(false, "no keys"), "no keys");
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
            Modifiers::LOGO | Modifiers::SHIFT,
        ] {
            assert_eq!(
                shortcut_on(true, &char("i"), unknown, modifiers),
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
            modifiers: if MAC {
                Modifiers::LOGO
            } else {
                Modifiers::CTRL | Modifiers::SHIFT
            },
            text: Some("t".into()),
            repeat: false,
        });
        assert_eq!(from_event(&event), Some(Action::NewTab));
    }
}
