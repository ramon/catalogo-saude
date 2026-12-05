//! Neutralizes text that comes from external sources before it reaches a log
//! line, an error message or the manifest.

/// Longest cell text copied into a log line.
pub const LOG_TEXT_LIMIT: usize = 80;

/// Most items a warning prints before it summarizes the rest.
pub const LOG_LIST_LIMIT: usize = 10;

/// Makes source text safe to print: control characters (such as ESC or line
/// breaks), format characters (bidirectional overrides, zero-width characters,
/// BOM, soft hyphen) and the line and paragraph separators are escaped, so a
/// value cannot forge log lines, reorder what a reader sees or drive the
/// terminal. Long values are truncated.
pub fn log_text(text: &str) -> String {
    log_excerpt(text, LOG_TEXT_LIMIT)
}

/// `log_text` with another length limit, for diagnostics that must keep more
/// of what the server said (a short excerpt of an error body, for example).
pub fn log_excerpt(text: &str, limit: usize) -> String {
    let mut shown = String::new();
    for (index, character) in text.chars().enumerate() {
        if index == limit {
            shown.push('\u{2026}');
            break;
        }
        push_safe(&mut shown, character);
    }
    shown
}

/// `log_text` without the length limit: the last net for an error message that
/// may carry text from a source through a library error.
pub fn log_escape(text: &str) -> String {
    let mut shown = String::new();
    for character in text.chars() {
        push_safe(&mut shown, character);
    }
    shown
}

fn push_safe(shown: &mut String, character: char) {
    if is_unsafe(character) {
        shown.extend(character.escape_default());
    } else {
        shown.push(character);
    }
}

/// Joins at most [`LOG_LIST_LIMIT`] rendered items. A longer list reads
/// `N valores, primeiros 10: a, b, …`, so a hostile source cannot turn one
/// warning into an unbounded line.
pub fn log_list<I, T>(items: I, render: impl Fn(T) -> String) -> String
where
    I: IntoIterator<Item = T>,
    I::IntoIter: ExactSizeIterator,
{
    let items = items.into_iter();
    let total = items.len();
    let shown = items
        .take(LOG_LIST_LIMIT)
        .map(render)
        .collect::<Vec<_>>()
        .join(", ");
    if total <= LOG_LIST_LIMIT {
        shown
    } else {
        format!("{total} valores, primeiros {LOG_LIST_LIMIT}: {shown}, \u{2026}")
    }
}

/// Characters of the general categories Cc (`is_control`), Cf, Zl and Zp.
fn is_unsafe(character: char) -> bool {
    character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') || is_format(character)
}

/// General category Cf of Unicode 17.0.0. The ranges were generated with
/// `python3 -c` over `unicodedata.category(chr(c)) == 'Cf'` for every code
/// point (`unicodedata.unidata_version == '17.0.0'`); regenerate them when
/// the project moves to a newer Unicode version.
fn is_format(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_text_escapes_control_characters_and_truncates() {
        assert_eq!(log_text("IFA"), "IFA");
        assert_eq!(log_text("Ação"), "Ação");
        assert_eq!(log_text("a\u{1b}[31mb\nc\r"), "a\\u{1b}[31mb\\nc\\r");
        let long = "x".repeat(200);
        let shown = log_text(&long);
        assert_eq!(shown.chars().count(), LOG_TEXT_LIMIT + 1);
        assert!(shown.ends_with('\u{2026}'));
    }

    #[test]
    fn log_text_escapes_format_line_and_paragraph_separators() {
        for (character, escaped) in [
            ('\u{202E}', "\\u{202e}"),
            ('\u{200B}', "\\u{200b}"),
            ('\u{FEFF}', "\\u{feff}"),
            ('\u{2066}', "\\u{2066}"),
            ('\u{00AD}', "\\u{ad}"),
            ('\u{2028}', "\\u{2028}"),
            ('\u{2029}', "\\u{2029}"),
            ('\u{E0041}', "\\u{e0041}"),
        ] {
            assert_eq!(log_text(&format!("a{character}b")), format!("a{escaped}b"));
        }
        // One sample of every range of the Cf table, at both ends.
        for character in [
            '\u{0600}',
            '\u{0605}',
            '\u{061C}',
            '\u{06DD}',
            '\u{070F}',
            '\u{0890}',
            '\u{0891}',
            '\u{08E2}',
            '\u{180E}',
            '\u{200F}',
            '\u{202A}',
            '\u{2060}',
            '\u{2064}',
            '\u{206F}',
            '\u{FFF9}',
            '\u{FFFB}',
            '\u{110BD}',
            '\u{110CD}',
            '\u{13430}',
            '\u{1343F}',
            '\u{1BCA0}',
            '\u{1BCA3}',
            '\u{1D173}',
            '\u{1D17A}',
            '\u{E0001}',
            '\u{E007F}',
        ] {
            let shown = log_text(&character.to_string());
            assert!(
                shown.starts_with("\\u{") && shown.is_ascii(),
                "U+{:04X} was not escaped: {shown}",
                character as u32
            );
        }
        // The characters just outside the ranges stay readable.
        for character in [
            '\u{00AC}',
            '\u{00AE}',
            '\u{0606}',
            '\u{2065}',
            '\u{2070}',
            '\u{E0080}',
        ] {
            assert_eq!(log_text(&character.to_string()), character.to_string());
        }
        // Ordinary letters, accents and dashes stay readable.
        assert_eq!(log_text("Ação — célula"), "Ação — célula");
    }

    #[test]
    fn log_excerpt_keeps_more_but_still_escapes() {
        let text = format!("{}\u{202e}\n", "x".repeat(150));
        let shown = log_excerpt(&text, 240);
        assert!(shown.ends_with("\\u{202e}\\n"), "{shown}");
        assert_eq!(log_excerpt(&text, 100).chars().count(), 101);
    }

    #[test]
    fn log_escape_does_not_truncate() {
        let text = format!("{}\u{202e}", "x".repeat(300));
        let shown = log_escape(&text);
        assert!(shown.starts_with("xxx") && shown.ends_with("\\u{202e}"));
        assert_eq!(shown.chars().filter(|c| *c == 'x').count(), 300);
    }

    #[test]
    fn log_list_keeps_short_lists_and_caps_long_ones() {
        let items = (1..=10).map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            log_list(&items, |item| item.clone()),
            "1, 2, 3, 4, 5, 6, 7, 8, 9, 10"
        );
        let items = (1..=11).map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            log_list(&items, |item| item.clone()),
            "11 valores, primeiros 10: 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, \u{2026}"
        );
        assert_eq!(log_list(Vec::<String>::new(), |item| item), "");
    }

    #[test]
    fn log_list_renders_through_the_sanitizer() {
        let items = vec!["a\nb".to_string()];
        assert_eq!(log_list(&items, |item| log_text(item)), "a\\nb");
    }
}
