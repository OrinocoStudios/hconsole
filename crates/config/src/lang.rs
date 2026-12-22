//! The language of what the app says: English, or Spanish with
//! `[ui] language = "es"`. Each text sits next to its translation, where it
//! is used: [`tr`] for a fixed one, [`say!`] for one with values in it.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "es")]
    Spanish,
}

static SPANISH: AtomicBool = AtomicBool::new(false);

/// Sets the language of the whole process, once, when the config is read.
pub fn speak(language: Language) {
    SPANISH.store(language == Language::Spanish, Ordering::Relaxed);
}

pub fn spanish() -> bool {
    SPANISH.load(Ordering::Relaxed)
}

pub fn tr(english: &'static str, spanish: &'static str) -> &'static str {
    if self::spanish() { spanish } else { english }
}

/// `format!` in the app's language: `say!("{n} tabs", "{n} pestañas")`.
#[macro_export]
macro_rules! say {
    ($english:literal, $spanish:literal $(, $value:expr)* $(,)?) => {
        if $crate::lang::spanish() {
            format!($spanish $(, $value)*)
        } else {
            format!($english $(, $value)*)
        }
    };
}
