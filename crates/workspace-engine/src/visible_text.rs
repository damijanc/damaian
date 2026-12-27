//! Text written by someone else, made safe to show (spec 118 Task 6).
//!
//! A skill's text can hide what it says: control characters move a terminal
//! cursor, and direction overrides and invisible characters change what a
//! reader sees in any interface. The CLI and the desktop app both show it
//! through here, so there is one list of characters to keep.

/// `text` with control characters, and characters that are invisible or reorder
/// the text around them, written as `\u{…}`. Line breaks and tabs stay.
pub fn visible_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    for character in text.replace("\r\n", "\n").chars() {
        if is_hidden(character) || (character.is_control() && !matches!(character, '\n' | '\t')) {
            output.extend(character.escape_unicode());
        } else {
            output.push(character);
        }
    }
    output
}

/// [`visible_text`] on one line, for text that belongs in a row.
pub fn visible_line(text: &str) -> String {
    visible_text(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Whether `character` is invisible or reorders the text around it.
pub(crate) fn is_hidden(character: char) -> bool {
    matches!(
        character,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_and_reordering_characters_are_spelled_out() {
        assert_eq!(
            visible_text("a\u{202e}b\u{200b}c\u{e0041}d\u{1b}[2K\re"),
            "a\\u{202e}b\\u{200b}c\\u{e0041}d\\u{1b}[2K\\u{d}e"
        );
        // Blank to the eye, but none of them a space.
        for blank in ['\u{34f}', '\u{115f}', '\u{3164}', '\u{ffa0}', '\u{180b}'] {
            assert_eq!(
                visible_text(&blank.to_string()),
                blank.escape_unicode().to_string()
            );
        }
    }

    #[test]
    fn ordinary_text_line_breaks_and_tabs_are_unchanged() {
        let text = "Überprüfe 変更 ✅\n\tnext\n";
        assert_eq!(visible_text(text), text);
        assert_eq!(visible_text("one\r\ntwo"), "one\ntwo");
    }

    #[test]
    fn a_line_stays_one_line() {
        assert_eq!(visible_line("a\n  b\t\u{202e}c\n"), "a b \\u{202e}c");
    }
}
