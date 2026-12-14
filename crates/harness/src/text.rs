//! Small text helpers shared by the preamble and the handoff.

/// `text` cut to `max` chars, with an ellipsis when something was cut.
pub(crate) fn cap(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_short_text_whole() {
        assert_eq!(cap("Use for X. Also Y.", 120), "Use for X. Also Y.");
    }

    #[test]
    fn cuts_long_text_on_a_char_boundary() {
        let cut = cap(&"ñ".repeat(200), 120);
        assert_eq!(cut.chars().count(), 121);
        assert!(cut.ends_with('…'));
    }
}
