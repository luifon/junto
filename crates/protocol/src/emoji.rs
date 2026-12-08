//! The one reading of an emoji, for a reaction (ADR 0408) and for a sound (ADR 0524).

/// The longest text that is read as an emoji, in bytes.
pub const LONGEST_EMOJI_BYTES: usize = 64;

/// The canonical text of one standard emoji, or `None` when `text` is not one.
pub fn canonical(text: &str) -> Option<&'static str> {
    if text.len() > LONGEST_EMOJI_BYTES {
        return None;
    }
    emojis::get(text).map(emojis::Emoji::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_standard_emoji_reads_as_its_canonical_text() {
        assert_eq!(canonical("🎺"), Some("🎺"));
        assert_eq!(canonical("👍🏽"), Some("👍🏽"));
        assert_eq!(canonical("🎺🎺"), None);
        assert_eq!(canonical("trumpet"), None);
        assert_eq!(canonical(""), None);
        assert_eq!(canonical(&"🎺".repeat(17)), None);
    }
}
