//! Alone in its process: the language is one for the whole of it.

use config::lang::{Language, speak, tr};
use config::say;

#[test]
fn texts_follow_the_language() {
    let n = 2;
    assert_eq!(tr("Tabs", "Pestañas"), "Tabs");
    assert_eq!(say!("{n} of {}", "{n} de {}", 3), "2 of 3");
    speak(Language::Spanish);
    assert_eq!(tr("Tabs", "Pestañas"), "Pestañas");
    assert_eq!(say!("{n} of {}", "{n} de {}", 3), "2 de 3");
}
