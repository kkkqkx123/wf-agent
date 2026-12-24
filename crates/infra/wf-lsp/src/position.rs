//! LSP position encoding conversion for a single line.
//!
//! LSP `Position.character` counts UTF-16 code units by default while
//! Rust strings index by UTF-8 bytes. The frontend (Monaco) also counts
//! UTF-16 units, so the bridge negotiates `utf-16` only and this module
//! serves the typed consumers (document registry incremental edits).
//! Offsets landing inside a multi-unit character have no valid mapping
//! and return `None` instead of silently rounding.

/// Convert a UTF-16 code-unit offset within `line` to a UTF-8 byte offset.
/// `line` must not carry its line terminator.
pub fn utf16_offset_to_utf8_byte(line: &str, utf16_offset: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte_idx, ch) in line.char_indices() {
        if units == utf16_offset {
            return Some(byte_idx);
        }
        let width = ch.len_utf16();
        if units + width > utf16_offset {
            // The offset falls inside this character (only possible for
            // characters wider than one UTF-16 unit).
            return None;
        }
        units += width;
    }
    if units == utf16_offset {
        Some(line.len())
    } else {
        None
    }
}

/// Convert a UTF-8 byte offset within `line` to a UTF-16 code-unit offset.
/// `line` must not carry its line terminator, and `byte_offset` must land
/// on a character boundary.
pub fn utf8_byte_to_utf16_offset(line: &str, byte_offset: usize) -> Option<usize> {
    if byte_offset > line.len() || !line.is_char_boundary(byte_offset) {
        return None;
    }
    let mut units = 0usize;
    for (byte_idx, ch) in line.char_indices() {
        if byte_idx == byte_offset {
            break;
        }
        units += ch.len_utf16();
    }
    Some(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_offsets_match_between_encodings() {
        assert_eq!(utf16_offset_to_utf8_byte("hello", 0), Some(0));
        assert_eq!(utf16_offset_to_utf8_byte("hello", 5), Some(5));
        assert_eq!(utf8_byte_to_utf16_offset("hello", 3), Some(3));
    }

    #[test]
    fn emoji_takes_two_utf16_units_but_four_utf8_bytes() {
        // "a😀b": bytes 0,1..5,5 ; UTF-16 units 0,1..3,3
        let line = "a😀b";
        assert_eq!(utf16_offset_to_utf8_byte(line, 1), Some(1));
        assert_eq!(utf16_offset_to_utf8_byte(line, 3), Some(5));
        assert_eq!(utf16_offset_to_utf8_byte(line, 4), Some(6));
        assert_eq!(utf8_byte_to_utf16_offset(line, 5), Some(3));
    }

    #[test]
    fn offset_inside_a_surrogate_pair_is_rejected() {
        let line = "😀";
        assert_eq!(utf16_offset_to_utf8_byte(line, 1), None);
    }

    #[test]
    fn cjk_characters_are_one_unit_three_bytes() {
        let line = "中文x";
        assert_eq!(utf16_offset_to_utf8_byte(line, 2), Some(6));
        assert_eq!(utf8_byte_to_utf16_offset(line, 6), Some(2));
        assert_eq!(utf8_byte_to_utf16_offset(line, 7), Some(3));
    }

    #[test]
    fn out_of_range_and_mid_character_offsets_are_none() {
        assert_eq!(utf16_offset_to_utf8_byte("ab", 3), None);
        assert_eq!(utf8_byte_to_utf16_offset("中文", 2), None);
        assert_eq!(utf8_byte_to_utf16_offset("ab", 9), None);
    }
}
