//! A string literal printed from its value: the UTF-8 escape and write
//! (`write_quoted_string_literal` with text that has no unpaired surrogate)
//! against the code-unit path it replaced (`quote_javascript_string` +
//! `TextWriter::write_string_literal_utf16`), which stays for values with an
//! unpaired surrogate.

use super::*;
use tsc_types::{JsStr, JsString};

fn code_unit_escape(text: &str, quote: LiteralQuote, no_ascii_escaping: bool) -> String {
    let units = text.encode_utf16().collect::<Vec<_>>();
    String::from_utf16(&escape_literal_text(&units, quote, no_ascii_escaping))
        .expect("the code-unit escape of a value without unpaired surrogates is UTF-16")
}

fn utf8_escape(text: &str, quote: LiteralQuote, no_ascii_escaping: bool) -> String {
    let mut out = String::new();
    escape_literal_str_into(text, quote, no_ascii_escaping, &mut out);
    out
}

const QUOTES: [LiteralQuote; 3] = [
    LiteralQuote::Double,
    LiteralQuote::Single,
    LiteralQuote::Backtick,
];

#[test]
fn scalar_values_escape_as_their_code_units_do() {
    // Each scalar alone, between letters, and before a digit / `{` / LF (the
    // escapes that look at the next unit: NUL, `${`, CR LF).
    let scalars = (0..=0x10ffff_u32)
        .filter(|value| {
            *value < 0x3000
                || (0xd7f0..=0xe0ff).contains(value)
                || *value % 0x101 == 0
                || *value >= 0x10fff0
        })
        .filter_map(char::from_u32);
    for scalar in scalars {
        for context in ["", "a", "0", "{", "\n", "\u{1F600}"] {
            let text = format!("x{scalar}{context}");
            for quote in QUOTES {
                for no_ascii_escaping in [false, true] {
                    assert_eq!(
                        utf8_escape(&text, quote, no_ascii_escaping),
                        code_unit_escape(&text, quote, no_ascii_escaping),
                        "U+{:04X} before {context:?}, {quote:?}, no_ascii_escaping={no_ascii_escaping}",
                        u32::from(scalar)
                    );
                }
            }
        }
    }
}

#[test]
fn the_context_sensitive_escapes_match_the_code_units() {
    for text in [
        "",
        "\0",
        "\u{0}0",
        "\u{0}9",
        "\0a",
        "a\0",
        "\r",
        "\r\n",
        "\n",
        "\r\r\n",
        "\n\r",
        "$",
        "${",
        "$$",
        "$ {",
        "${}",
        "`${a}`",
        "'\"`",
        "\\",
        "\\\\n",
        "\u{7f}",
        "\u{80}",
        "\u{85}",
        "\u{2028}\u{2029}",
        "\u{ffff}",
        "\u{10000}",
        "\u{1F600}a\u{1F600}",
        "é𝒳中\u{301}",
        "\t\u{b}\u{c}\u{8}\u{1}\u{1f}",
        "a long run of printable ASCII text without any escape at all, 0123456789 ~!@#%^&*()_+",
    ] {
        for quote in QUOTES {
            for no_ascii_escaping in [false, true] {
                assert_eq!(
                    utf8_escape(text, quote, no_ascii_escaping),
                    code_unit_escape(text, quote, no_ascii_escaping),
                    "{text:?}, {quote:?}, no_ascii_escaping={no_ascii_escaping}"
                );
            }
        }
    }
}

fn writer_kinds() -> Vec<TextWriter> {
    let mut writers = Vec::new();
    for new_line in [NewLineKind::LineFeed, NewLineKind::CarriageReturnLineFeed] {
        writers.push(create_text_writer(new_line));
        writers.push(TextWriter::change_tracker(new_line, 4));
        // tsgo's snippet writer: a write holding `$` records its escape.
        writers.push(TextWriter::snippet_change_tracker(new_line, 4));
    }
    writers.push(TextWriter::single_line());
    // Display parts: the literal is one STRING part.
    writers.push(TextWriter::display_parts());
    writers
}

fn prefixed(mut writer: TextWriter, prefix: usize) -> TextWriter {
    match prefix {
        1 => {
            // Non-ASCII text before: the literal's UTF-16 columns start after it.
            writer.write("π😀 = ");
        }
        2 => {
            // An unpaired surrogate already in the output (the UTF-16 view).
            writer.write_literal_utf16(&[0xd800]);
            writer.write_line(true);
            writer.increase_indent();
        }
        3 => {
            writer.defer_trailing_semicolons();
            writer.write_trailing_semicolon(";");
        }
        _ => {}
    }
    writer
}

#[test]
fn the_utf8_write_leaves_every_writer_as_the_code_unit_write_does() {
    let values = [
        "plain",
        "",
        "a'b\"c",
        "$",
        "${x}",
        "tab\tand\nnew\rline",
        "é𝒳中",
        "\u{2028}\u{85}\0 1",
        "\u{1F600}\u{1F600}",
        "\\path\\to",
    ];
    for writer in writer_kinds() {
        for prefix in 0..4 {
            for value in values {
                for single_quote in [false, true] {
                    for no_ascii_escaping in [false, true] {
                        let mut by_units = prefixed(writer.clone(), prefix);
                        let quoted = quote_javascript_string(
                            &value.encode_utf16().collect::<Vec<_>>(),
                            single_quote,
                            no_ascii_escaping,
                        );
                        by_units.write_string_literal_utf16(quoted.code_units());
                        let mut by_utf8 = prefixed(writer.clone(), prefix);
                        write_quoted_string_literal(
                            &mut by_utf8,
                            JsStr::from(value),
                            single_quote,
                            no_ascii_escaping,
                        );
                        assert_eq!(
                            by_utf8, by_units,
                            "{value:?} prefix={prefix} single={single_quote} no_ascii_escaping={no_ascii_escaping}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_non_ascii_literal_advances_the_column_by_its_utf16_units() {
    let mut writer = create_text_writer(NewLineKind::LineFeed);
    write_quoted_string_literal(&mut writer, JsStr::from("é😀"), false, true);
    assert_eq!(writer.text(), "\"é😀\"");
    // `"` + é (1 unit) + 😀 (2 units) + `"`
    assert_eq!(writer.column(), 5);
    assert_eq!(writer.text_position().value(), 5);
    let mut escaped = create_text_writer(NewLineKind::LineFeed);
    write_quoted_string_literal(&mut escaped, JsStr::from("é😀"), false, false);
    assert_eq!(escaped.text(), "\"\\u00E9\\uD83D\\uDE00\"");
    assert_eq!(escaped.column(), 20);
}

#[test]
fn a_literal_with_dollar_records_its_snippet_escape_and_display_part() {
    let mut snippet = TextWriter::snippet_change_tracker(NewLineKind::LineFeed, 4);
    write_quoted_string_literal(&mut snippet, JsStr::from("${a}"), false, false);
    let escapes = snippet
        .take_snippet_escapes()
        .expect("a snippet writer records escapes");
    assert_eq!(escapes.len(), 1);
    assert_eq!((escapes[0].pos, escapes[0].end), (0, 6));
    assert_eq!(escapes[0].text, "\"\\${a}\"");
    let mut parts = TextWriter::display_parts();
    write_quoted_string_literal(&mut parts, JsStr::from("é"), true, true);
    let parts = parts
        .take_display_parts()
        .expect("a display parts writer records parts");
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].text, "'é'");
}

#[test]
fn a_value_with_an_unpaired_surrogate_keeps_the_code_unit_path() {
    let lone = JsString::from_code_units(&[0x61, 0xd800, 0x62]);
    assert!(lone.as_js().as_str().is_none());
    for no_ascii_escaping in [false, true] {
        let mut by_units = create_text_writer(NewLineKind::LineFeed);
        let quoted = quote_javascript_string(&lone.as_js().to_utf16(), false, no_ascii_escaping);
        by_units.write_string_literal_utf16(quoted.code_units());
        let mut written = create_text_writer(NewLineKind::LineFeed);
        write_quoted_string_literal(&mut written, lone.as_js(), false, no_ascii_escaping);
        assert_eq!(written, by_units);
        assert_eq!(written.text(), "\"a\\uD800b\"");
    }
}
