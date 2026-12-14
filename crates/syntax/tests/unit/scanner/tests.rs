use super::*;

#[test]
fn ascii_trivia_matches_the_class_table_at_every_bound() {
    fn check(bytes: &[u8]) {
        for end in 0..=bytes.len() {
            let mut len = 0;
            let mut line_break = false;
            for &byte in &bytes[..end] {
                let class = BYTE_CLASS[byte as usize];
                if !matches!(class, HORIZONTAL | LINE_BREAK) {
                    break;
                }
                len += 1;
                line_break |= class == LINE_BREAK;
            }
            assert_eq!(ascii_trivia_run(&bytes[..end]), (len, line_break));
        }
    }
    for byte in 0..=255 {
        check(&[b' ', byte]);
        check(&[b'\t', b'\r', b'\n', byte]);
    }
    for text in [
        " \t\x0b\x0c",
        "\r\n    π",
        " \u{2028}\u{2029}",
        " \u{a0}",
        " /*end*/",
    ] {
        check(text.as_bytes());
    }

    let text = "/** doc\r */  \t\r\n   ident\u{2028}\u{2029}\u{a0}/*end*/";
    for skip in [true, false] {
        let mut scanner = Scanner::new(text, LanguageVariant::Standard);
        scanner.set_skip_trivia(skip);
        loop {
            let before = scanner.save();
            let kind = scanner.scan();
            let after = scanner.save();
            let value = scanner.token_value().to_owned();
            scanner.restore(before);
            assert_eq!(scanner.scan(), kind);
            assert_eq!(scanner.save(), after);
            assert_eq!(scanner.token_value(), value.as_js());
            if kind == SyntaxKind::EndOfFileToken {
                break;
            }
        }
    }
}

#[test]
fn ascii_trivia_preserves_token_starts_and_flags_across_other_trivia() {
    let text = " \t\r\n\x0b\x0c\u{a0}/** doc */\u{2028} \t* \tπ \r";
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    scanner.set_skip_jsdoc_leading_asterisks(true);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.full_start_pos(), 0);
    assert_eq!(scanner.token_start(), text.find('π').unwrap());
    assert_eq!(scanner.token_value(), "π");
    assert!(scanner.has_preceding_line_break());
    assert!(scanner.has_preceding_jsdoc_comment());
    assert!(scanner.has_preceding_jsdoc_leading_asterisks());

    let previous_end = scanner.pos();
    assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);
    assert_eq!(scanner.full_start_pos(), previous_end);
    assert_eq!(scanner.token_start(), text.len());
    assert!(scanner.has_preceding_line_break());
    assert!(!scanner.has_preceding_jsdoc_comment());
    assert!(!scanner.has_preceding_jsdoc_leading_asterisks());
}

#[test]
fn ascii_trivia_keeps_returned_whitespace_grouping_and_range_boundaries() {
    let text = " \t\u{a0} \r\nx";
    let cr = text.find('\r').unwrap();
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    scanner.set_skip_trivia(false);
    assert_eq!(scanner.scan(), SyntaxKind::WhitespaceTrivia);
    assert_eq!(scanner.token_start(), 0);
    assert_eq!(scanner.pos(), cr);
    assert!(!scanner.has_preceding_line_break());

    scanner.reset_range(cr, cr + 1);
    assert_eq!(scanner.scan(), SyntaxKind::NewLineTrivia);
    assert_eq!(scanner.token_start(), cr);
    assert_eq!(scanner.pos(), cr + 2);
    assert!(scanner.has_preceding_line_break());

    scanner.set_skip_trivia(true);
    scanner.reset_range(cr, cr + 1);
    assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);
    assert_eq!(scanner.full_start_pos(), cr);
    assert_eq!(scanner.token_start(), cr + 1);
    assert_eq!(scanner.pos(), cr + 1);
    assert!(scanner.has_preceding_line_break());
}

#[test]
fn punctuation_trivia_and_eof_clear_a_previous_cooked_value() {
    for skip in [false, true] {
        let mut scanner = Scanner::new(
            "'long cooked \\uD800' \t; // comment\n",
            LanguageVariant::Standard,
        );
        scanner.set_skip_trivia(skip);
        assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);
        assert!(scanner.token_value_source().is_none());
        loop {
            let full_start = scanner.pos();
            let kind = scanner.scan();
            assert_eq!(scanner.token_value(), "");
            assert_eq!(scanner.token_value_source(), Some(""));
            assert_eq!(scanner.full_start_pos(), full_start);
            if kind == SyntaxKind::EndOfFileToken {
                break;
            }
        }
    }
}

#[test]
fn multiline_comments_match_the_bounded_star_and_forward_separator_searches() {
    // Only a bounded byte slice can end with an isolated E2 in a UTF-8 source.
    assert_eq!(multiline_last_line(b"\n\xe2"), Some(1));
    assert_eq!(multiline_last_line(b"\xe2"), None);
    for text in [
        "/*x*****************x***/",
        "/** @link a\r\n * @ts-ignore\nother\u{2026} */",
        "/*\u{2028}x\r\u{2029}\u{a0}* @ts-expect-error */",
        "/*\u{2029}\u{2026}\u{2028}\t * @ts-ignore */",
        "/* @ts-ignore",
        "/**/",
    ] {
        // The byte-oriented production path runs only for scalar-boundary ends.
        for end in (2..=text.len()).filter(|&end| text.is_char_boundary(end)) {
            let bytes = text.as_bytes();
            let closing = memchr::memchr_iter(b'*', &bytes[2..end])
                .map(|i| 2 + i)
                .find(|&i| bytes.get(i + 1) == Some(&b'/'));
            let body_end = closing.unwrap_or(end);
            let ascii = memchr::memrchr2(b'\r', b'\n', &bytes[2..body_end]).map(|i| i + 3);
            let unicode_start = ascii.unwrap_or(2);
            let mut last_line = ascii;
            for index in memchr::memchr_iter(0xe2, &bytes[unicode_start..body_end]) {
                let i = unicode_start + index;
                if matches!(bytes.get(i..i + 3), Some([0xe2, 0x80, 0xa8 | 0xa9])) {
                    last_line = Some(i + 3);
                }
            }
            for skip in [false, true] {
                let mut actual = Scanner::new(text, LanguageVariant::Standard);
                actual.reset_range(0, end);
                actual.set_skip_trivia(skip);
                // Seed an earlier diagnostic to pin the order of any appended one.
                actual.error_at(0, 1, &gen::Invalid_character);
                let mut expected = Scanner::new(text, LanguageVariant::Standard);
                expected.reset_range(0, end);
                expected.set_skip_trivia(skip);
                expected.error_at(0, 1, &gen::Invalid_character);
                expected.pos = closing.map_or(end, |i| i + 2);
                if last_line.is_some() {
                    expected
                        .token_flags
                        .insert(TokenFlags::PRECEDING_LINE_BREAK);
                }
                if expected.byte_at(2) == Some(b'*')
                    && expected.byte_at(3) != Some(b'/')
                    && expected.should_parse_jsdoc()
                {
                    expected
                        .token_flags
                        .insert(TokenFlags::PRECEDING_JSDOC_COMMENT);
                }
                expected.append_if_comment_directive(
                    last_line.unwrap_or(0),
                    CommentDirectiveRegEx::MultiLine,
                );
                if closing.is_none() {
                    expected.unterminated_comment_error();
                }
                if skip {
                    expected.token_start = expected.pos;
                    expected.token = SyntaxKind::EndOfFileToken;
                } else {
                    expected.token = SyntaxKind::MultiLineCommentTrivia;
                    if closing.is_none() {
                        expected.token_flags.insert(TokenFlags::UNTERMINATED);
                    }
                }
                assert_eq!(actual.scan(), expected.token);
                assert_eq!(actual.save(), expected.save(), "{text:?} at {end}");
                assert_eq!(actual.errors, expected.errors);
                assert_eq!(actual.comment_directives, expected.comment_directives);
            }
        }
    }
}

#[test]
fn bulk_bodies_keep_unicode_directive_lines_and_bounded_lookahead() {
    let text = "/* ASCII 😀\u{2028} * @ts-ignore */x";
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert!(scanner.has_preceding_line_break());
    let directives = scanner.take_comment_directives();
    assert_eq!(directives.len(), 1);
    assert_eq!(directives[0].pos as usize, text.find(" * @").unwrap());

    let mut scanner = Scanner::new("/* body */x", LanguageVariant::Standard);
    scanner.reset_range(0, "/* body *".len());
    assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);
    assert_eq!(scanner.pos(), "/* body */".len());
    assert!(scanner.errors().is_empty());

    let mut scanner = Scanner::new("'é'", LanguageVariant::Standard);
    scanner.reset_range(0, 2);
    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);
    assert_eq!(scanner.token_value(), "");
    assert_eq!(scanner.pos(), 1);
    assert!(scanner.is_unterminated());
}

#[test]
fn identifier_words_match_ascii_alphanumeric_at_every_offset_and_bound() {
    let sample = *b"01234567Zz1AZaa9az092ZAaazZA123490azAYZ10z2yr02z";
    for i in 0..sample.len() {
        for byte in u8::MIN..=u8::MAX {
            let mut bytes = sample;
            bytes[i] = byte;
            for end in 0..=bytes.len() {
                let expected = if byte.is_ascii_alphanumeric() {
                    end
                } else {
                    end.min(i)
                };
                assert_eq!(
                    ascii_alphanumeric_run(&bytes[..end]),
                    expected,
                    "{i} {byte} {end}"
                );
            }
        }
    }
    for i in 0..8 {
        let mut bytes = [0xff; 8];
        bytes[..i].fill(b'z');
        assert_eq!(ascii_alphanumeric_run(&bytes), i);
    }
}

#[test]
fn ascii_identifier_answers_and_mixed_continuations() {
    // '$' and '_' can move a name into the continuation loop at any
    // byte, including the first or last byte of a word and the range end.
    for special in ['$', '_'] {
        for i in 0..32 {
            let prefix = "x".repeat(i);
            let text = format!(r"{prefix}{special}9_é\u0061!");
            let mut scanner = Scanner::new(&text, LanguageVariant::Standard);
            assert_eq!(scanner.scan(), SyntaxKind::Identifier);
            assert_eq!(
                scanner.token_value(),
                format!("{prefix}{special}9_éa").as_str()
            );
            assert_eq!(scanner.scan(), SyntaxKind::ExclamationToken);
            scanner.reset_range(0, i + 1);
            assert_eq!(scanner.scan(), SyntaxKind::Identifier);
            assert_eq!(scanner.token_value_source(), Some(&text[..i + 1]));
            assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);
        }
    }
    let starts = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ$_";
    for byte in 0..=127u8 {
        let expected_start = starts.contains(&byte);
        let expected_part = expected_start || b"0123456789".contains(&byte);
        assert_eq!(chars::is_identifier_start(char::from(byte)), expected_start);
        assert_eq!(chars::is_identifier_part(char::from(byte)), expected_part);
    }
    let mut scanner = Scanner::new("ascii_0é𐐀\\u0061! ascii0\\u0030", LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "ascii_0é𐐀a");
    assert_eq!(scanner.scan(), SyntaxKind::ExclamationToken);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "ascii00");
}

#[test]
fn copied_states_restore_nested_cooked_values_in_any_order() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<ScannerState>();
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ByteTokenIter<'static>>();
    assert_send_sync::<TokenScanner<'static>>();
    let text = r#"'long cooked value \uD800' 'second \uD800\uDC00' plain"#;
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);
    let first = scanner.save();
    let first_units: Vec<_> = scanner.token_value().code_units().collect();
    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);
    let second = scanner.save();
    let second_units: Vec<_> = scanner.token_value().code_units().collect();
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    let source = scanner.save();
    for _ in 0..3 {
        scanner.restore(first);
        assert_eq!(
            scanner.token_value().code_units().collect::<Vec<_>>(),
            first_units
        );
        assert_eq!(scanner.save(), first);
        scanner.restore(source);
        assert_eq!(scanner.token_value_source(), Some("plain"));
        scanner.restore(second);
        assert_eq!(
            scanner.token_value().code_units().collect::<Vec<_>>(),
            second_units
        );
        assert_eq!(scanner.save(), second);
    }
    scanner.restore(first);
    scanner.reset_range(0, 1);
    scanner.scan();
    scanner.restore(second);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value_source(), Some("plain"));
}

#[test]
fn body_runs_preserve_unicode_line_ends_directives_and_wtf8_seams() {
    let text = "/* ASCII body 😀\r\n * @ts-ignore */'a😀\\uD800\\\n\\uDC00z'";
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);
    assert!(scanner.has_preceding_line_break());
    assert_eq!(
        scanner.token_value().code_units().collect::<Vec<_>>(),
        "a😀𐀀z".encode_utf16().collect::<Vec<_>>()
    );
    let directive = scanner.take_comment_directives();
    assert_eq!(directive.len(), 1);
    assert_eq!(directive[0].kind, CommentDirectiveKind::Ignore);
    assert_eq!(directive[0].pos as usize, text.find(" * @").unwrap());
    assert_eq!(directive[0].end as usize, text.find("'a").unwrap());

    let text = "`ASCII 😀\r\nnext\u{2028}line${x}tail\\uD800\\uDC00`";
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::TemplateHead);
    assert_eq!(scanner.token_value(), "ASCII 😀\nnext\u{2028}line");
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.scan(), SyntaxKind::CloseBraceToken);
    assert_eq!(
        scanner.re_scan_template_token(false),
        SyntaxKind::TemplateTail
    );
    assert_eq!(
        scanner.token_value().code_units().collect::<Vec<_>>(),
        "tail𐀀".encode_utf16().collect::<Vec<_>>()
    );
}

#[test]
fn identifier_tables_are_esnext_for_bmp_and_supplementary_code_points() {
    // tsgo has only the ESNext tables (stringutil/identifier.go): U+08A1
    // and U+10400 start and continue identifiers. Above the BMP, Rust
    // advances one scalar while diagnostics project two UTF-16 code units.
    for text in ["\u{08a1}", "\u{10400}"] {
        let mut start = Scanner::new(text, LanguageVariant::Standard);
        assert_eq!(start.scan(), SyntaxKind::Identifier, "{text:?}");
        assert_eq!(start.pos(), text.len(), "{text:?}");
        assert!(start.errors().is_empty(), "{text:?}");

        let with_prefix = format!("a{text}");
        let mut part = Scanner::new(&with_prefix, LanguageVariant::Standard);
        assert_eq!(part.scan(), SyntaxKind::Identifier, "{text:?}");
        assert_eq!(part.pos(), with_prefix.len(), "{text:?}");
    }
}

#[test]
fn comment_only_input_has_no_tokens() {
    assert_eq!(
        scan_tokens("// line\n/* block */\n", LanguageVariant::Standard),
        Vec::new()
    );
}

#[test]
fn token_after_trivia_gets_preceding_line_break_flag() {
    assert_eq!(
        scan_tokens("// line\nx", LanguageVariant::Standard),
        vec![TokenRecord {
            kind: SyntaxKind::Identifier,
            start: 8,
            end: 9,
            preceding_line_break: true,
        }]
    );
}

#[test]
fn byte_token_stream_is_lazy_and_uses_parser_positions() {
    let text = "/* 😀 */\nconst 才能 = 1;";
    let mut tokens = scan_byte_tokens(text, LanguageVariant::Standard);

    let first = tokens.next().expect("const token");
    assert_eq!(first.kind, SyntaxKind::ConstKeyword);
    assert_eq!(first.start as usize, text.find("const").unwrap());
    assert_eq!(first.end as usize, text.find("const").unwrap() + 5);
    assert!(first.preceding_line_break);

    let identifier = tokens.next().expect("identifier token");
    assert_eq!(identifier.kind, SyntaxKind::Identifier);
    assert_eq!(
        &text[identifier.start as usize..identifier.end as usize],
        "才能"
    );
    assert_eq!(tokens.count(), 3);
}

#[test]
fn jsdoc_scanner_preserves_comment_text_and_tag_boundaries() {
    let text = "hello mail@host {@link X} @foo-bar";
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);

    assert_eq!(
        scanner.scan_jsdoc_comment_text_token(false),
        SyntaxKind::JSDocCommentTextToken
    );
    assert_eq!(scanner.token_value(), "hello mail@host ");
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::OpenBraceToken);
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::AtToken);
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "link");
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::WhitespaceTrivia);
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "X");
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::CloseBraceToken);
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::WhitespaceTrivia);
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::AtToken);
    assert_eq!(scanner.scan_jsdoc_token(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "foo-bar");
}

#[test]
fn jsdoc_type_mode_skips_one_leading_asterisk_per_line() {
    let text = "{Foo\n * | Bar}";
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    scanner.set_skip_jsdoc_leading_asterisks(true);

    assert_eq!(scanner.scan(), SyntaxKind::OpenBraceToken);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "Foo");
    assert_eq!(scanner.scan(), SyntaxKind::BarToken);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "Bar");
    assert_eq!(scanner.scan(), SyntaxKind::CloseBraceToken);

    scanner.set_skip_jsdoc_leading_asterisks(false);
}

#[test]
fn shebang_at_start_is_trivia() {
    assert_eq!(
        scan_tokens("#!/usr/bin/env node\n", LanguageVariant::Standard),
        Vec::new()
    );
}

#[test]
fn dump_positions_are_utf16_offsets() {
    assert_eq!(
        scan_tokens("/* \u{1f600} */x", LanguageVariant::Standard),
        vec![TokenRecord {
            kind: SyntaxKind::Identifier,
            start: 8,
            end: 9,
            preceding_line_break: false,
        }]
    );
}

#[test]
fn unterminated_block_comment_reports_1010() {
    let mut scanner = Scanner::new("/* unterminated", LanguageVariant::Standard);

    assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);

    // tsc pins: the error sits at the end of text, zero width.
    assert_eq!(scanner.errors().len(), 1);
    assert_eq!(scanner.errors()[0].message.code, 1010);
    assert_eq!(scanner.errors()[0].start, "/* unterminated".len());
    assert_eq!(scanner.errors()[0].length, 0);
}

#[test]
fn save_restore_rewinds_position_and_errors() {
    let mut scanner = Scanner::new("/* unterminated", LanguageVariant::Standard);
    let saved = scanner.save();

    assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);
    assert_eq!(scanner.errors().len(), 1);

    scanner.restore(saved);

    assert_eq!(scanner.pos(), 0);
    assert_eq!(scanner.errors(), &[]);
}

#[test]
fn ordinary_token_lookahead_can_cross_a_scan_range_boundary() {
    let mut scanner = Scanner::new("**/", LanguageVariant::Standard);
    scanner.reset_range(0, 1);

    // tsc uses unchecked punctuation lookahead after checking only the
    // first code unit against scanRange's end.
    assert_eq!(scanner.scan(), SyntaxKind::AsteriskAsteriskToken);
    assert_eq!(scanner.pos(), 2);
}

fn directives_of(text: &str) -> Vec<CommentDirective> {
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    while scanner.scan() != SyntaxKind::EndOfFileToken {}
    scanner.take_comment_directives()
}

#[test]
fn single_line_comment_directives_are_collected() {
    let text = "// @ts-ignore\nlet x;\n/// @ts-expect-error\nlet y;\n";
    assert_eq!(
        directives_of(text),
        vec![
            CommentDirective {
                pos: 0,
                end: "// @ts-ignore".len() as u32,
                kind: CommentDirectiveKind::Ignore,
            },
            CommentDirective {
                pos: text.find("///").unwrap() as u32,
                end: text.find("///").unwrap() as u32 + "/// @ts-expect-error".len() as u32,
                kind: CommentDirectiveKind::ExpectError,
            },
        ]
    );
}

#[test]
fn trailing_single_line_comment_is_a_directive() {
    // The comment slice starts at `//` regardless of what precedes
    // it on the line.
    assert_eq!(directives_of("let a = 1; // @ts-ignore\nlet x;\n").len(), 1);
}

#[test]
fn four_slashes_are_not_a_directive() {
    // ^\/\/\/?  allows at most three slashes before the pragma.
    assert_eq!(directives_of("////@ts-ignore\n"), Vec::new());
    assert_eq!(directives_of("///@ts-ignore\n").len(), 1);
}

#[test]
fn directive_name_has_no_word_boundary() {
    // tsc's regex quirk: `@ts-ignored` matches as `@ts-ignore`.
    assert_eq!(
        directives_of("// @ts-ignored\n")[0].kind,
        CommentDirectiveKind::Ignore
    );
}

#[test]
fn multi_line_directive_matches_only_the_last_line() {
    // Interior lines never match, whatever they contain.
    assert_eq!(
        directives_of("/*\n@ts-ignore\nrest\n*/\nlet x;\n"),
        Vec::new()
    );
    assert_eq!(directives_of("/*\n@ts-ignore\n*/\nlet x;\n"), Vec::new());

    // One-liner: the last line IS the whole comment.
    let one_liner = "/* @ts-ignore */\nlet x;\n";
    assert_eq!(
        directives_of(one_liner),
        vec![CommentDirective {
            pos: 0,
            end: "/* @ts-ignore */".len() as u32,
            kind: CommentDirectiveKind::Ignore,
        }]
    );

    // Closing-line directive: pos is the LAST line's start, end is
    // one past `*/`; leading whitespace and a star shell are
    // allowed by ^(?:\/|\*)*\s* after trimStart.
    let closing = "/* leading\n * @ts-expect-error */\nlet x;\n";
    let last_line = closing.find(" * @").unwrap();
    assert_eq!(
        directives_of(closing),
        vec![CommentDirective {
            pos: last_line as u32,
            end: closing.find("*/").unwrap() as u32 + 2,
            kind: CommentDirectiveKind::ExpectError,
        }]
    );

    // A bare space between star-shell runs breaks the match.
    assert_eq!(directives_of("/*\n * * @ts-ignore */\n"), Vec::new());
}

#[test]
fn unterminated_multi_line_comment_still_appends_its_directive() {
    // tsc appends before the unterminated-comment error.
    let text = "/* @ts-ignore";
    assert_eq!(
        directives_of(text),
        vec![CommentDirective {
            pos: 0,
            end: text.len() as u32,
            kind: CommentDirectiveKind::Ignore,
        }]
    );
}

#[test]
fn template_literal_interior_is_not_a_directive() {
    assert_eq!(
        directives_of("const s = `\n// @ts-ignore\n`;\n"),
        Vec::new()
    );
}

#[test]
fn js_whitespace_diverges_from_scanner_whitespace_where_tsc_does() {
    // U+0085 / U+200B: scanner trivia, not regex \s.
    assert!(is_single_line_whitespace('\u{0085}'));
    assert!(!is_js_whitespace('\u{0085}'));
    assert!(is_single_line_whitespace('\u{200B}'));
    assert!(!is_js_whitespace('\u{200B}'));
    // U+FEFF is in both.
    assert!(is_js_whitespace('\u{FEFF}'));
    assert_eq!(directives_of("//\u{0085}@ts-ignore\n"), Vec::new());
    assert_eq!(directives_of("//\u{FEFF}@ts-ignore\n").len(), 1);
}

#[test]
fn scans_keywords_and_punctuation() {
    let tokens = scan_tokens(
        "class C { async m() { return x?.y ?? 1; } }",
        LanguageVariant::Standard,
    )
    .into_iter()
    .map(|token| token.kind)
    .collect::<Vec<_>>();

    assert_eq!(
        tokens,
        vec![
            SyntaxKind::ClassKeyword,
            SyntaxKind::Identifier,
            SyntaxKind::OpenBraceToken,
            SyntaxKind::AsyncKeyword,
            SyntaxKind::Identifier,
            SyntaxKind::OpenParenToken,
            SyntaxKind::CloseParenToken,
            SyntaxKind::OpenBraceToken,
            SyntaxKind::ReturnKeyword,
            SyntaxKind::Identifier,
            SyntaxKind::QuestionDotToken,
            SyntaxKind::Identifier,
            SyntaxKind::QuestionQuestionToken,
            SyntaxKind::NumericLiteral,
            SyntaxKind::SemicolonToken,
            SyntaxKind::CloseBraceToken,
            SyntaxKind::CloseBraceToken,
        ]
    );
}

#[test]
fn greater_than_compounds_wait_for_rescan() {
    let tokens = scan_tokens("a >= b >> c >>>= d", LanguageVariant::Standard)
        .into_iter()
        .map(|token| token.kind)
        .collect::<Vec<_>>();

    assert_eq!(
        tokens,
        vec![
            SyntaxKind::Identifier,
            SyntaxKind::GreaterThanToken,
            SyntaxKind::EqualsToken,
            SyntaxKind::Identifier,
            SyntaxKind::GreaterThanToken,
            SyntaxKind::GreaterThanToken,
            SyntaxKind::Identifier,
            SyntaxKind::GreaterThanToken,
            SyntaxKind::GreaterThanToken,
            SyntaxKind::GreaterThanToken,
            SyntaxKind::EqualsToken,
            SyntaxKind::Identifier,
        ]
    );
}

#[test]
fn unicode_identifier_ranges_match_tsc_table() {
    let tokens = scan_tokens("var 才能ソЫ = 1;", LanguageVariant::Standard)
        .into_iter()
        .map(|token| token.kind)
        .collect::<Vec<_>>();

    assert_eq!(
        tokens,
        vec![
            SyntaxKind::VarKeyword,
            SyntaxKind::Identifier,
            SyntaxKind::EqualsToken,
            SyntaxKind::NumericLiteral,
            SyntaxKind::SemicolonToken,
        ]
    );
}

#[test]
fn string_escape_sequences_set_value_and_flags() {
    let mut scanner = Scanner::new("\"\\n\\t\\x41\\u0042\\u{43}\"", LanguageVariant::Standard);

    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);

    assert_eq!(scanner.token_value(), "\n\tABC");
    assert!(scanner.token_flags.contains(TokenFlags::HEX_ESCAPE));
    assert!(scanner.token_flags.contains(TokenFlags::UNICODE_ESCAPE));
    assert!(scanner
        .token_flags
        .contains(TokenFlags::EXTENDED_UNICODE_ESCAPE));
    assert!(scanner.errors().is_empty());
}

#[test]
fn invalid_extended_unicode_escape_reports_1198() {
    let mut scanner = Scanner::new("\"\\u{110000}\"", LanguageVariant::Standard);

    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);

    assert!(scanner
        .token_flags
        .contains(TokenFlags::CONTAINS_INVALID_ESCAPE));
    assert_eq!(
        scanner
            .errors()
            .iter()
            .map(|error| error.message.code)
            .collect::<Vec<_>>(),
        vec![1198]
    );
}

#[test]
fn unterminated_string_reports_1002() {
    let mut scanner = Scanner::new("\"abc", LanguageVariant::Standard);

    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);

    assert!(scanner.token_flags.contains(TokenFlags::UNTERMINATED));
    assert_eq!(scanner.errors().len(), 1);
    assert_eq!(scanner.errors()[0].message.code, 1002);
}

#[test]
fn string_escape_oracle_pins() {
    struct Case {
        text: &'static str,
        value: &'static str,
        flags: u32,
        errors: &'static [(usize, usize, u32)],
    }

    let cases = [
        Case {
            text: "\"\\n\"",
            value: "\n",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\t\"",
            value: "\t",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\b\"",
            value: "\u{0008}",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\v\"",
            value: "\u{000b}",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\f\"",
            value: "\u{000c}",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\r\"",
            value: "\r",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\'\"",
            value: "'",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "'\\\"'",
            value: "\"",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\0\"",
            value: "\0",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\x41\"",
            value: "A",
            flags: 4096,
            errors: &[],
        },
        Case {
            text: "\"\\u0042\"",
            value: "B",
            flags: 1024,
            errors: &[],
        },
        Case {
            text: "\"\\u{43}\"",
            value: "C",
            flags: 8,
            errors: &[],
        },
        Case {
            text: "\"a\\\nb\"",
            value: "ab",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"a\\\r\nb\"",
            value: "ab",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "\"\\xG\"",
            value: "\\xG",
            flags: 2048,
            errors: &[(3, 0, 1125)],
        },
        Case {
            text: "\"\\u00G0\"",
            value: "\\u00G0",
            flags: 2048,
            errors: &[(5, 0, 1125)],
        },
        Case {
            text: "\"\\u{}\"",
            value: "\\u{}",
            flags: 2048,
            errors: &[(4, 0, 1125)],
        },
        Case {
            text: "\"\\u{110000}\"",
            value: "\\u{110000}",
            flags: 2048,
            errors: &[(4, 6, 1198)],
        },
        Case {
            text: "\"\\u{41\"",
            value: "\\u{41",
            flags: 2048,
            errors: &[(6, 0, 1199)],
        },
        Case {
            text: "\"\\8\"",
            value: "8",
            flags: 2048,
            errors: &[(1, 2, 1488)],
        },
        Case {
            text: "\"\\123\"",
            value: "S",
            flags: 2048,
            errors: &[(1, 4, 1487)],
        },
        Case {
            text: "\"abc",
            value: "abc",
            flags: 4,
            errors: &[(4, 0, 1002)],
        },
    ];

    for case in cases {
        let mut scanner = Scanner::new(case.text, LanguageVariant::Standard);

        assert_eq!(scanner.scan(), SyntaxKind::StringLiteral, "{}", case.text);
        assert_eq!(scanner.token_value(), case.value, "{}", case.text);
        assert_eq!(scanner.token_flags.0, case.flags, "{}", case.text);
        assert_eq!(
            scanner
                .errors()
                .iter()
                .map(|error| (error.start, error.length, error.message.code))
                .collect::<Vec<_>>(),
            case.errors,
            "{}",
            case.text
        );
    }
}

#[test]
fn numeric_literal_oracle_pins() {
    struct Case {
        text: &'static str,
        kind: SyntaxKind,
        end: usize,
        value: &'static str,
        flags: u32,
        errors: &'static [(usize, usize, u32)],
    }

    let cases = [
        Case {
            text: "1_2",
            kind: SyntaxKind::NumericLiteral,
            end: 3,
            value: "12",
            flags: 512,
            errors: &[],
        },
        Case {
            text: "1__2",
            kind: SyntaxKind::NumericLiteral,
            end: 4,
            value: "12",
            flags: 16896,
            errors: &[(2, 1, 6189)],
        },
        Case {
            text: "1_",
            kind: SyntaxKind::NumericLiteral,
            end: 2,
            value: "1",
            flags: 16896,
            errors: &[(1, 1, 6188)],
        },
        Case {
            text: "0_1",
            kind: SyntaxKind::NumericLiteral,
            end: 3,
            value: "1",
            flags: 16896,
            errors: &[(1, 1, 6188)],
        },
        Case {
            text: "01",
            kind: SyntaxKind::NumericLiteral,
            end: 2,
            value: "1",
            flags: 32,
            errors: &[(0, 2, 1121)],
        },
        Case {
            text: "08",
            kind: SyntaxKind::NumericLiteral,
            end: 2,
            value: "8",
            flags: 8192,
            errors: &[(0, 2, 1489)],
        },
        Case {
            text: "1e2",
            kind: SyntaxKind::NumericLiteral,
            end: 3,
            value: "100",
            flags: 16,
            errors: &[],
        },
        Case {
            text: "1e+n",
            kind: SyntaxKind::NumericLiteral,
            end: 4,
            value: "1",
            flags: 16,
            errors: &[(3, 0, 1124), (0, 4, 1352)],
        },
        Case {
            text: "1.0n",
            kind: SyntaxKind::NumericLiteral,
            end: 4,
            value: "1",
            flags: 0,
            errors: &[(0, 4, 1353)],
        },
        Case {
            text: "1n",
            kind: SyntaxKind::BigIntLiteral,
            end: 2,
            value: "1n",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "0xAFn",
            kind: SyntaxKind::BigIntLiteral,
            end: 5,
            value: "0xafn",
            flags: 64,
            errors: &[],
        },
        Case {
            text: "0x_f",
            kind: SyntaxKind::NumericLiteral,
            end: 4,
            value: "15",
            flags: 576,
            errors: &[(2, 1, 6188)],
        },
        Case {
            text: "0x",
            kind: SyntaxKind::NumericLiteral,
            end: 1,
            value: "0",
            flags: 0,
            errors: &[(1, 1, 1351)],
        },
        Case {
            text: "0b101n",
            kind: SyntaxKind::BigIntLiteral,
            end: 6,
            value: "5n",
            flags: 128,
            errors: &[],
        },
        Case {
            text: "0b_",
            kind: SyntaxKind::NumericLiteral,
            end: 3,
            value: "0",
            flags: 640,
            errors: &[(2, 1, 6188), (2, 1, 6188), (3, 0, 1177)],
        },
        Case {
            text: "0o77n",
            kind: SyntaxKind::BigIntLiteral,
            end: 5,
            value: "63n",
            flags: 256,
            errors: &[],
        },
        Case {
            text: ".5",
            kind: SyntaxKind::NumericLiteral,
            end: 2,
            value: "0.5",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "00.1",
            kind: SyntaxKind::NumericLiteral,
            end: 2,
            value: "0",
            flags: 32,
            errors: &[(0, 2, 1121)],
        },
    ];

    for case in cases {
        let mut scanner = Scanner::new(case.text, LanguageVariant::Standard);

        assert_eq!(scanner.scan(), case.kind, "{}", case.text);
        assert_eq!(scanner.pos(), case.end, "{}", case.text);
        assert_eq!(scanner.token_value(), case.value, "{}", case.text);
        assert_eq!(scanner.token_flags.0, case.flags, "{}", case.text);
        assert_eq!(
            scanner
                .errors()
                .iter()
                .map(|error| (error.start, error.length, error.message.code))
                .collect::<Vec<_>>(),
            case.errors,
            "{}",
            case.text
        );
    }
}

#[test]
fn legacy_octal_after_minus_reports_from_minus() {
    let mut scanner = Scanner::new("-01", LanguageVariant::Standard);

    assert_eq!(scanner.scan(), SyntaxKind::MinusToken);
    assert_eq!(scanner.scan(), SyntaxKind::NumericLiteral);

    assert_eq!(scanner.token_value(), "1");
    assert_eq!(scanner.token_flags.0, 32);
    assert_eq!(scanner.errors().len(), 1);
    assert_eq!(scanner.errors()[0].start, 0);
    assert_eq!(scanner.errors()[0].length, 3);
    assert_eq!(scanner.errors()[0].message.code, 1121);
    assert_eq!(scanner.errors()[0].args, vec!["-0o1".to_owned()]);
}

#[test]
fn template_literal_oracle_pins() {
    struct Case {
        text: &'static str,
        kind: SyntaxKind,
        end: usize,
        value: &'static str,
        flags: u32,
        errors: &'static [(usize, usize, u32)],
    }

    let cases = [
        Case {
            text: "`a`",
            kind: SyntaxKind::NoSubstitutionTemplateLiteral,
            end: 3,
            value: "a",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "`a${b}`",
            kind: SyntaxKind::TemplateHead,
            end: 4,
            value: "a",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "`a\\nb`",
            kind: SyntaxKind::NoSubstitutionTemplateLiteral,
            end: 6,
            value: "a\nb",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "`a\r\nb`",
            kind: SyntaxKind::NoSubstitutionTemplateLiteral,
            end: 6,
            value: "a\nb",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "`a\rb`",
            kind: SyntaxKind::NoSubstitutionTemplateLiteral,
            end: 5,
            value: "a\nb",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "`\\xG`",
            kind: SyntaxKind::NoSubstitutionTemplateLiteral,
            end: 5,
            value: "\\xG",
            flags: 2048,
            errors: &[],
        },
        Case {
            text: "`\\u{110000}`",
            kind: SyntaxKind::NoSubstitutionTemplateLiteral,
            end: 12,
            value: "\\u{110000}",
            flags: 2048,
            errors: &[],
        },
        Case {
            text: "`abc",
            kind: SyntaxKind::NoSubstitutionTemplateLiteral,
            end: 4,
            value: "abc",
            flags: 4,
            errors: &[(4, 0, 1160)],
        },
    ];

    for case in cases {
        let mut scanner = Scanner::new(case.text, LanguageVariant::Standard);

        assert_eq!(scanner.scan(), case.kind, "{}", case.text);
        assert_eq!(scanner.pos(), case.end, "{}", case.text);
        assert_eq!(scanner.token_value(), case.value, "{}", case.text);
        assert_eq!(scanner.token_flags.0, case.flags, "{}", case.text);
        assert_eq!(
            scanner
                .errors()
                .iter()
                .map(|error| (error.start, error.length, error.message.code))
                .collect::<Vec<_>>(),
            case.errors,
            "{}",
            case.text
        );
    }
}

#[test]
fn rescan_template_token_oracle_pins() {
    struct Case {
        text: &'static str,
        is_tagged_template: bool,
        kind: SyntaxKind,
        end: usize,
        value: &'static str,
        flags: u32,
        errors: &'static [(usize, usize, u32)],
    }

    let cases = [
        Case {
            text: "}tail`",
            is_tagged_template: false,
            kind: SyntaxKind::TemplateTail,
            end: 6,
            value: "tail",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "}mid${x}`",
            is_tagged_template: false,
            kind: SyntaxKind::TemplateMiddle,
            end: 6,
            value: "mid",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "}\\xG`",
            is_tagged_template: false,
            kind: SyntaxKind::TemplateTail,
            end: 5,
            value: "\\xG",
            flags: 2048,
            errors: &[(3, 0, 1125)],
        },
        Case {
            text: "}\\u{110000}`",
            is_tagged_template: false,
            kind: SyntaxKind::TemplateTail,
            end: 12,
            value: "\\u{110000}",
            flags: 2048,
            errors: &[(4, 6, 1198)],
        },
        Case {
            text: "}\\xG`",
            is_tagged_template: true,
            kind: SyntaxKind::TemplateTail,
            end: 5,
            value: "\\xG",
            flags: 2048,
            errors: &[],
        },
    ];

    for case in cases {
        let mut scanner = Scanner::new(case.text, LanguageVariant::Standard);

        assert_eq!(scanner.scan(), SyntaxKind::CloseBraceToken, "{}", case.text);
        assert_eq!(
            scanner.re_scan_template_token(case.is_tagged_template),
            case.kind,
            "{}",
            case.text
        );
        assert_eq!(scanner.pos(), case.end, "{}", case.text);
        assert_eq!(scanner.token_value(), case.value, "{}", case.text);
        assert_eq!(scanner.token_flags.0, case.flags, "{}", case.text);
        assert_eq!(
            scanner
                .errors()
                .iter()
                .map(|error| (error.start, error.length, error.message.code))
                .collect::<Vec<_>>(),
            case.errors,
            "{}",
            case.text
        );
    }
}

#[test]
fn rescan_greater_less_and_hash_oracle_pins() {
    let cases = [
        (">=", SyntaxKind::GreaterThanEqualsToken, 2),
        (">>=", SyntaxKind::GreaterThanGreaterThanEqualsToken, 3),
        (">>>", SyntaxKind::GreaterThanGreaterThanGreaterThanToken, 3),
        (
            ">>>=",
            SyntaxKind::GreaterThanGreaterThanGreaterThanEqualsToken,
            4,
        ),
    ];

    for (text, expected_kind, expected_end) in cases {
        let mut scanner = Scanner::new(text, LanguageVariant::Standard);
        assert_eq!(scanner.scan(), SyntaxKind::GreaterThanToken, "{text}");
        assert_eq!(scanner.re_scan_greater_token(), expected_kind, "{text}");
        assert_eq!(scanner.pos(), expected_end, "{text}");
    }

    let mut scanner = Scanner::new("<<", LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::LessThanLessThanToken);
    assert_eq!(scanner.re_scan_less_than_token(), SyntaxKind::LessThanToken);
    assert_eq!(scanner.pos(), 1);

    let mut scanner = Scanner::new("#x", LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::PrivateIdentifier);
    assert_eq!(scanner.re_scan_hash_token(), SyntaxKind::HashToken);
    assert_eq!(scanner.pos(), 1);
}

#[test]
fn rescan_slash_regex_extent_oracle_pins() {
    struct Case {
        text: &'static str,
        first: SyntaxKind,
        end: usize,
        value: &'static str,
        flags: u32,
        errors: &'static [(usize, usize, u32)],
    }

    let cases = [
        Case {
            text: "/abc/g",
            first: SyntaxKind::SlashToken,
            end: 6,
            value: "/abc/g",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "/a[b\\/]c/i",
            first: SyntaxKind::SlashToken,
            end: 10,
            value: "/a[b\\/]c/i",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "/=x/",
            first: SyntaxKind::SlashEqualsToken,
            end: 4,
            value: "/=x/",
            flags: 0,
            errors: &[],
        },
        Case {
            text: "/unterminated",
            first: SyntaxKind::SlashToken,
            end: 13,
            value: "/unterminated",
            flags: 4,
            errors: &[(0, 13, 1161)],
        },
        Case {
            text: "/abc\nnext",
            first: SyntaxKind::SlashToken,
            end: 4,
            value: "/abc",
            flags: 4,
            errors: &[(0, 4, 1161)],
        },
    ];

    for case in cases {
        let mut scanner = Scanner::new(case.text, LanguageVariant::Standard);

        assert_eq!(scanner.scan(), case.first, "{}", case.text);
        assert_eq!(
            scanner.re_scan_slash_token(false),
            SyntaxKind::RegularExpressionLiteral,
            "{}",
            case.text
        );
        assert_eq!(scanner.pos(), case.end, "{}", case.text);
        assert_eq!(scanner.token_value(), case.value, "{}", case.text);
        assert_eq!(scanner.token_flags.0, case.flags, "{}", case.text);
        assert_eq!(
            scanner
                .errors()
                .iter()
                .map(|error| (error.start, error.length, error.message.code))
                .collect::<Vec<_>>(),
            case.errors,
            "{}",
            case.text
        );
    }
}

#[test]
fn jsx_scanner_oracle_pins() {
    struct JsxCase {
        text: &'static str,
        kind: SyntaxKind,
        end: usize,
        value: &'static str,
        errors: &'static [(usize, usize, u32)],
    }

    let cases = [
        JsxCase {
            text: "<div",
            kind: SyntaxKind::LessThanToken,
            end: 1,
            value: "",
            errors: &[],
        },
        JsxCase {
            text: "</div",
            kind: SyntaxKind::LessThanSlashToken,
            end: 2,
            value: "",
            errors: &[],
        },
        JsxCase {
            text: "hello {x}",
            kind: SyntaxKind::JsxText,
            end: 6,
            value: "hello ",
            errors: &[],
        },
        JsxCase {
            text: "  \n  <x",
            kind: SyntaxKind::JsxTextAllWhiteSpaces,
            end: 5,
            value: "  \n  ",
            errors: &[],
        },
        JsxCase {
            text: "a>b",
            kind: SyntaxKind::JsxText,
            end: 3,
            value: "a>b",
            errors: &[(1, 1, 1382)],
        },
        JsxCase {
            text: "a}b",
            kind: SyntaxKind::JsxText,
            end: 3,
            value: "a}b",
            errors: &[(1, 1, 1381)],
        },
    ];

    for case in cases {
        let mut scanner = Scanner::new(case.text, LanguageVariant::Jsx);

        assert_eq!(scanner.scan_jsx_token(true), case.kind, "{}", case.text);
        assert_eq!(scanner.pos(), case.end, "{}", case.text);
        assert_eq!(scanner.token_value(), case.value, "{}", case.text);
        assert_eq!(
            scanner
                .errors()
                .iter()
                .map(|error| (error.start, error.length, error.message.code))
                .collect::<Vec<_>>(),
            case.errors,
            "{}",
            case.text
        );
    }
}

#[test]
fn jsx_identifier_and_attribute_value_oracle_pins() {
    let mut scanner = Scanner::new("foo-bar", LanguageVariant::Jsx);
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.scan_jsx_identifier(), SyntaxKind::Identifier);
    assert_eq!(scanner.pos(), 7);
    assert_eq!(scanner.token_value(), "foo-bar");

    let mut scanner = Scanner::new("class-name", LanguageVariant::Jsx);
    assert_eq!(scanner.scan(), SyntaxKind::ClassKeyword);
    assert_eq!(scanner.scan_jsx_identifier(), SyntaxKind::Identifier);
    assert_eq!(scanner.pos(), 10);
    assert_eq!(scanner.token_value(), "class-name");

    let mut scanner = Scanner::new("\"a\\nb\"", LanguageVariant::Jsx);
    assert_eq!(
        scanner.scan_jsx_attribute_value(),
        SyntaxKind::StringLiteral
    );
    assert_eq!(scanner.pos(), 6);
    assert_eq!(scanner.token_value(), "a\\nb");
    assert!(scanner.errors().is_empty());

    let mut scanner = Scanner::new("\"a\nb\"", LanguageVariant::Jsx);
    assert_eq!(
        scanner.scan_jsx_attribute_value(),
        SyntaxKind::StringLiteral
    );
    assert_eq!(scanner.pos(), 5);
    assert_eq!(scanner.token_value(), "a\nb");
    assert!(scanner.errors().is_empty());
}

#[test]
fn template_raw_text_decodes_to_lossless_utf16() {
    assert_eq!(template_text_utf16("\u{FFFD}", Some("\\uD800")), [0xD800]);
    assert_eq!(template_text_utf16("\u{FFFD}", Some("\\u{DC00}")), [0xDC00]);
    assert_eq!(
        template_text_utf16("😀", Some("\\u{1F600}")),
        [0xD83D, 0xDE00]
    );
    assert_eq!(
        template_text_utf16("\\uD800", Some("\\\\uD800")),
        "\\uD800".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(template_text_utf16("\u{FFFD}", Some("\u{FFFD}")), [0xFFFD]);
    assert_eq!(
        template_text_utf16("a\nb", Some("a\r\nb")),
        "a\nb".encode_utf16().collect::<Vec<_>>()
    );
}

#[test]
fn template_raw_text_decodes_report_mode_escapes_and_guards_other_modes() {
    // Two extended escapes forming a pair are two U+FFFD in the cooked
    // String but one lossless pair (`"\u{D800}\u{DC00}" === "\u{10000}"`).
    assert_eq!(
        template_text_utf16("\u{FFFD}\u{FFFD}", Some("\\u{D800}\\u{DC00}")),
        [0xD800, 0xDC00]
    );
    // Report mode (untagged): an octal escape cooks to its code and keeps
    // the surrogate next to it.
    assert_eq!(
        template_text_utf16("\u{1}\u{FFFD}", Some("\\1\\u{D800}")),
        [0x0001, 0xD800]
    );
    assert_eq!(
        template_text_utf16("\08", Some("\\08")),
        [0x0000, b'8' as u16]
    );
    assert_eq!(template_text_utf16("8", Some("\\8")), [b'8' as u16]);
    // A tagged fragment kept the invalid escape verbatim: the decode
    // disagrees outside surrogate positions and the cooked text wins.
    assert_eq!(
        template_text_utf16("\\1", Some("\\1")),
        "\\1".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(
        template_text_utf16("\\u{D800}", Some("\\u{D800}\\u{D800}")),
        "\\u{D800}".encode_utf16().collect::<Vec<_>>()
    );
    // Unescaped CR alone also cooks to LF in a template.
    assert_eq!(
        template_text_utf16("a\nb", Some("a\rb")),
        "a\nb".encode_utf16().collect::<Vec<_>>()
    );
    // Malformed escapes keep their raw slice (report mode), then scanning
    // resumes on the next character.
    assert_eq!(
        template_text_utf16("\\xZ\u{FFFD}", Some("\\xZ\\u{D800}")),
        [b'\\' as u16, b'x' as u16, b'Z' as u16, 0xD800]
    );
}

#[test]
fn string_literal_raw_text_decodes_to_lossless_utf16() {
    // The rows' shape: an extended escape naming a lone surrogate.
    assert_eq!(string_literal_text_utf16("\u{FFFD}", "\\u{D800}"), [0xD800]);
    assert_eq!(string_literal_text_utf16("\u{FFFD}", "\\u{DC00}"), [0xDC00]);
    assert_eq!(string_literal_text_utf16("\u{FFFD}", "\\uD800"), [0xD800]);
    assert_eq!(
        string_literal_text_utf16("😀", "\\u{1F600}"),
        [0xD83D, 0xDE00]
    );
    assert_eq!(
        string_literal_text_utf16("\u{FFFD}\u{FFFD}", "\\uD800\\u{DC00}"),
        [0xD800, 0xDC00]
    );
    // A real U+FFFD, spelled or literal, stays U+FFFD.
    assert_eq!(string_literal_text_utf16("\u{FFFD}", "\\uFFFD"), [0xFFFD]);
    assert_eq!(string_literal_text_utf16("\u{FFFD}", "\u{FFFD}"), [0xFFFD]);
    // An escaped backslash is text, not an escape.
    assert_eq!(
        string_literal_text_utf16("\\u{D800}\u{FFFD}", "\\\\u{D800}\\u{D800}"),
        "\\u{D800}"
            .encode_utf16()
            .chain([0xD800])
            .collect::<Vec<_>>()
    );
    // Single-character escapes, quotes and `\0` before a digit.
    assert_eq!(
        string_literal_text_utf16(
            "\u{8}\t\n\u{B}\u{C}\r'\"\0\u{0}1",
            "\\b\\t\\n\\v\\f\\r\\'\\\"\\0\\u{0}1"
        ),
        [
            8,
            9,
            10,
            11,
            12,
            13,
            b'\'' as u16,
            b'"' as u16,
            0,
            0,
            b'1' as u16
        ]
    );
    // Line continuations cook to nothing (CRLF, LF, LS, PS).
    assert_eq!(
        string_literal_text_utf16("ab", "a\\\r\nb"),
        "ab".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(
        string_literal_text_utf16("ab", "a\\\nb"),
        "ab".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(
        string_literal_text_utf16("ab", "a\\\u{2028}b"),
        "ab".encode_utf16().collect::<Vec<_>>()
    );
    // Report-mode invalid escapes: octal, decimal, malformed hex, digitless,
    // out-of-range and unterminated extended escapes.
    assert_eq!(
        string_literal_text_utf16("\u{1}\u{FFFD}", "\\1\\u{D800}"),
        [0x0001, 0xD800]
    );
    assert_eq!(string_literal_text_utf16("\u{FF}", "\\377"), [0o377]);
    assert_eq!(
        string_literal_text_utf16("\u{3F}7", "\\777"),
        [0o77, b'7' as u16]
    );
    assert_eq!(string_literal_text_utf16("9", "\\9"), [b'9' as u16]);
    assert_eq!(
        string_literal_text_utf16("\\xZ\u{FFFD}", "\\xZ\\u{D800}"),
        [b'\\' as u16, b'x' as u16, b'Z' as u16, 0xD800]
    );
    assert_eq!(
        string_literal_text_utf16("\\u12G\u{FFFD}", "\\u12G\\u{D800}"),
        "\\u12G".encode_utf16().chain([0xD800]).collect::<Vec<_>>()
    );
    assert_eq!(
        string_literal_text_utf16("\\u{}", "\\u{}"),
        "\\u{}".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(
        string_literal_text_utf16("\\u{110000}\u{FFFD}", "\\u{110000}\\u{D800}"),
        "\\u{110000}"
            .encode_utf16()
            .chain([0xD800])
            .collect::<Vec<_>>()
    );
    assert_eq!(
        string_literal_text_utf16("\\u{D800", "\\u{D800"),
        "\\u{D800".encode_utf16().collect::<Vec<_>>()
    );
    // A backslash at the end of the spelling (unterminated token) is nothing.
    assert_eq!(
        string_literal_text_utf16("a", "a\\"),
        "a".encode_utf16().collect::<Vec<_>>()
    );
    // A value-changing synthesis never borrows the spelling.
    assert_eq!(
        string_literal_text_utf16("other", "\\u{D800}"),
        "other".encode_utf16().collect::<Vec<_>>()
    );
    // The string grammar keeps an unescaped CR (only templates cook it).
    assert_eq!(
        string_literal_text_utf16("a\rb", "a\rb"),
        "a\rb".encode_utf16().collect::<Vec<_>>()
    );
}

#[test]
fn jsdoc_parsing_mode_controls_preceding_comment_flag() {
    fn has_jsdoc_flag(text: &str, mode: JSDocParsingMode, is_typescript: bool) -> bool {
        let mut scanner = Scanner::new(text, LanguageVariant::Standard);
        scanner.set_jsdoc_parsing_mode(mode, is_typescript);
        scanner.scan();
        scanner.has_preceding_jsdoc_comment()
    }

    let ordinary = "/** @param {number} x */ function f() {}";
    let see = "/** @SEE f */ function f() {}";
    let link = "/** {@LINK f} */ function f() {}";

    assert!(has_jsdoc_flag(ordinary, JSDocParsingMode::ParseAll, true));
    assert!(!has_jsdoc_flag(
        ordinary,
        JSDocParsingMode::ParseNone,
        false
    ));
    assert!(!has_jsdoc_flag(
        ordinary,
        JSDocParsingMode::ParseForTypeErrors,
        true
    ));
    assert!(has_jsdoc_flag(
        see,
        JSDocParsingMode::ParseForTypeErrors,
        true
    ));
    assert!(has_jsdoc_flag(
        link,
        JSDocParsingMode::ParseForTypeErrors,
        true
    ));
    assert!(!has_jsdoc_flag(
        see,
        JSDocParsingMode::ParseForTypeInfo,
        true
    ));
    assert!(has_jsdoc_flag(
        ordinary,
        JSDocParsingMode::ParseForTypeErrors,
        false
    ));
    assert!(has_jsdoc_flag(
        ordinary,
        JSDocParsingMode::ParseForTypeInfo,
        false
    ));
}

#[test]
fn scanner_restore_rolls_back_the_errors_trivia_provenance() {
    let mut scanner = Scanner::new("/* unterminated", LanguageVariant::Standard);
    let before = scanner.save();
    scanner.scan();
    assert_eq!(scanner.errors().len(), 1);
    assert_eq!(
        scanner.errors()[0].trivia_kind,
        Some(SyntaxKind::MultiLineCommentTrivia)
    );
    scanner.restore(before);
    assert!(scanner.errors().is_empty());
    scanner.scan();
    assert_eq!(scanner.errors().len(), 1);
    assert_eq!(
        scanner.errors()[0].trivia_kind,
        Some(SyntaxKind::MultiLineCommentTrivia)
    );
}

/// A token's value is its source text unless an escape or a numeric
/// normalization cooked it; both read back as tsgo's token values.
#[test]
fn token_values_are_source_ranges_or_cooked_text() {
    let text = r#"plain ab\u0063d "str" 'x\ny' 1_000 0x1F 0b11n 12n 3.50 #p\u0061 /re+/g"#;
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    let mut values = Vec::new();
    loop {
        let token = scanner.scan();
        if token == SyntaxKind::EndOfFileToken {
            break;
        }
        if token == SyntaxKind::SlashToken {
            scanner.re_scan_slash_token(true);
        }
        values.push((
            scanner.token_value().to_string_lossy().into_owned(),
            scanner.token_value_source().is_some(),
        ));
    }
    let expected = [
        ("plain", true),
        ("abcd", false),
        ("str", true),
        ("x\ny", false),
        ("1000", false),
        ("31", false),
        ("3n", false),
        ("12n", true),
        ("3.5", false),
        ("#pa", false),
        ("/re+/g", true),
    ];
    let expected: Vec<(String, bool)> = expected
        .iter()
        .map(|&(value, source)| (value.to_owned(), source))
        .collect();
    assert_eq!(values, expected);
}

/// A saved cooked value survives the tokens scanned before the restore.
#[test]
fn a_restored_state_keeps_its_cooked_value() {
    let text = r#"'a\tb' c "d\u0065""#;
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);
    assert_eq!(scanner.token_value(), "a\tb");
    let state = scanner.save();
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.scan(), SyntaxKind::StringLiteral);
    assert_eq!(scanner.token_value(), "de");
    scanner.restore(state);
    assert_eq!(scanner.token_value(), "a\tb");
    assert_eq!(scanner.scan(), SyntaxKind::Identifier);
    assert_eq!(scanner.token_value(), "c");
}

#[test]
fn identifier_batches_stop_at_tokens_unicode_escapes_and_range_ends() {
    for length in 1..=97 {
        let identifier = format!("a{}", "b".repeat(length - 1));
        for (suffix, cooked, consumed) in [
            (";tail", "".to_owned(), 0),
            (" tail", "".to_owned(), 0),
            ("é;", "é".to_owned(), "é".len()),
            ("𐐀;", "𐐀".to_owned(), "𐐀".len()),
            (r"\u0061;", "a".to_owned(), 6),
        ] {
            let text = format!("{identifier}{suffix}");
            let mut scanner = Scanner::new(&text, LanguageVariant::Standard);
            assert_eq!(scanner.scan(), SyntaxKind::Identifier, "{length} {suffix}");
            assert_eq!(
                scanner.token_value(),
                format!("{identifier}{cooked}").as_str()
            );
            assert_eq!(scanner.pos(), identifier.len() + consumed);
            assert!(scanner.errors().is_empty());
        }
        let text = format!("{identifier}more");
        let mut scanner = Scanner::new(&text, LanguageVariant::Standard);
        scanner.reset_range(0, identifier.len());
        assert_eq!(scanner.scan(), SyntaxKind::Identifier);
        assert_eq!(scanner.token_value(), identifier.as_str());
        assert_eq!(scanner.pos(), identifier.len());
        assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);
    }
}

// Scalar reference from our own31600d085 scanner; only method names changed.
impl Scanner<'_> {
    fn scalar_scan_jsdoc_comment_text_token(&mut self, in_backticks: bool) -> SyntaxKind {
        self.full_start_pos = self.pos;
        self.token_start = self.pos;
        self.token_flags = TokenFlags::empty();
        self.value_clear();
        if self.pos >= self.end {
            self.token = SyntaxKind::EndOfFileToken;
            return self.token;
        }

        while let Some(ch) = self.current_char() {
            if is_line_break(ch) || ch == '`' {
                break;
            }
            if !in_backticks {
                if ch == '{' {
                    break;
                }
                // tsgo: `@` starts a tag only after white space and before an
                // identifier.
                if ch == '@' && self.pos > 0 {
                    let previous = self.text[..self.pos].chars().next_back();
                    let next = self.text
                        [self.pos + ch.len_utf8()..self.end.max(self.pos + ch.len_utf8())]
                        .chars()
                        .next();
                    if previous.is_some_and(is_single_line_whitespace)
                        && next.is_some_and(chars::is_identifier_start)
                    {
                        break;
                    }
                }
            }
            self.advance_char();
        }

        if self.pos == self.token_start {
            return self.scalar_scan_jsdoc_token();
        }
        self.value_source(self.token_start, self.pos);
        self.token = SyntaxKind::JSDocCommentTextToken;
        self.token
    }

    fn scalar_scan_jsdoc_token(&mut self) -> SyntaxKind {
        self.full_start_pos = self.pos;
        self.token_start = self.pos;
        self.token_flags = TokenFlags::empty();
        self.value_clear();
        let Some(ch) = self.current_char() else {
            self.token = SyntaxKind::EndOfFileToken;
            return self.token;
        };

        if is_single_line_whitespace(ch) {
            self.advance_char();
            while self.current_char().is_some_and(is_single_line_whitespace) {
                self.advance_char();
            }
            self.token = SyntaxKind::WhitespaceTrivia;
            return self.token;
        }
        if is_line_break(ch) {
            self.advance_char();
            if ch == '\r' && self.current_char() == Some('\n') {
                self.advance_char();
            }
            self.token_flags.insert(TokenFlags::PRECEDING_LINE_BREAK);
            self.token = SyntaxKind::NewLineTrivia;
            return self.token;
        }

        let punctuation = match ch {
            '@' => Some(SyntaxKind::AtToken),
            '*' => Some(SyntaxKind::AsteriskToken),
            '{' => Some(SyntaxKind::OpenBraceToken),
            '}' => Some(SyntaxKind::CloseBraceToken),
            '[' => Some(SyntaxKind::OpenBracketToken),
            ']' => Some(SyntaxKind::CloseBracketToken),
            '(' => Some(SyntaxKind::OpenParenToken),
            ')' => Some(SyntaxKind::CloseParenToken),
            '<' => Some(SyntaxKind::LessThanToken),
            '>' => Some(SyntaxKind::GreaterThanToken),
            '=' => Some(SyntaxKind::EqualsToken),
            ',' => Some(SyntaxKind::CommaToken),
            '.' => Some(SyntaxKind::DotToken),
            '`' => Some(SyntaxKind::BacktickToken),
            '#' => Some(SyntaxKind::HashToken),
            _ => None,
        };
        if let Some(kind) = punctuation {
            self.advance_char();
            self.token = kind;
            return self.token;
        }

        if ch == '\\' {
            if let Some(kind) = self.scan_identifier_escape_start() {
                return kind;
            }
            self.advance_char();
            self.token = SyntaxKind::Unknown;
            return self.token;
        }

        if chars::is_identifier_start(ch) {
            self.value_clear();
            self.advance_char();
            while let Some(next) = self.current_char() {
                if chars::is_identifier_part(next) || next == '-' {
                    if self.token_value.cooked {
                        self.cooked.push(next);
                    }
                    self.advance_char();
                    continue;
                }
                if next == '\\' {
                    let escape_start = self.pos;
                    if let Some((cooked, escape_flag)) = self.scan_unicode_escape() {
                        if chars::is_identifier_part(cooked) {
                            self.token_flags.insert(escape_flag);
                            self.value_cook_until(escape_start);
                            self.cooked.push(cooked);
                            continue;
                        }
                    }
                    self.pos = escape_start;
                }
                break;
            }
            return self.finish_identifier_token();
        }

        self.advance_char();
        self.token = SyntaxKind::Unknown;
        self.token
    }
}

#[test]
fn jsdoc_ascii_runs_match_scalar_token_and_text_scanning() {
    let mut inputs = vec![
        String::new(),
        "identifier-with-hyphens_012$ rest\t\u{b}\u{c}\r\n".to_owned(),
        "text {brace} @tag inline@text `fence @tag {text}` next".to_owned(),
        "text\u{a0}@名 value\u{2028}next\u{2029}last".to_owned(),
        "é𐐀-ASCII\\u0061-tail\\u{62}next ".to_owned(),
        "name\\u00zz tail\\u002d text\\u{110000} more\\uD800 end\\".to_owned(),
        "\\u0061bc \\u{62}cd \\u002d \\uD800".to_owned(),
        " \u{85}\u{a0}\u{1680}\u{2000}\u{202f}\u{205f}\u{3000}\u{feff} \t".to_owned(),
        "@*{}[]()<> =,.`# ".to_owned(),
    ];
    inputs.push((0..=127u8).map(char::from).collect());
    for byte in 0..=127u8 {
        inputs.push(format!("prefix{}suffix", char::from(byte)));
    }
    for text in inputs {
        for typescript in [false, true] {
            for mode in [
                JSDocParsingMode::ParseAll,
                JSDocParsingMode::ParseForTypeErrors,
            ] {
                for method in [0, 1, 2] {
                    let mut actual = Scanner::new(&text, LanguageVariant::Standard);
                    let mut scalar = Scanner::new(&text, LanguageVariant::Standard);
                    actual.set_jsdoc_parsing_mode(mode, typescript);
                    scalar.set_jsdoc_parsing_mode(mode, typescript);
                    for _ in 0..=text.len() + 1 {
                        let old_pos = actual.pos();
                        let kind = if method == 0 {
                            actual.scan_jsdoc_token()
                        } else {
                            actual.scan_jsdoc_comment_text_token(method == 2)
                        };
                        let expected = if method == 0 {
                            scalar.scalar_scan_jsdoc_token()
                        } else {
                            scalar.scalar_scan_jsdoc_comment_text_token(method == 2)
                        };
                        assert_eq!(kind, expected, "{text:?}, method {method}");
                        assert_jsdoc_scanners_match(&actual, &scalar, &text);
                        if kind == SyntaxKind::EndOfFileToken {
                            break;
                        }
                        assert!(actual.pos() > old_pos, "{text:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn jsdoc_ascii_runs_preserve_ranges_ending_inside_a_scalar() {
    let text = "ASCII é𐐀-identifier\t\u{a0} more\r\n";
    for end in 0..=text.len() {
        for method in [0, 1, 2] {
            let mut actual = Scanner::new(text, LanguageVariant::Standard);
            let mut scalar = Scanner::new(text, LanguageVariant::Standard);
            actual.reset_range(0, end);
            scalar.reset_range(0, end);
            for _ in 0..=text.len() + 1 {
                let old_pos = actual.pos();
                let kind = if method == 0 {
                    actual.scan_jsdoc_token()
                } else {
                    actual.scan_jsdoc_comment_text_token(method == 2)
                };
                let expected = if method == 0 {
                    scalar.scalar_scan_jsdoc_token()
                } else {
                    scalar.scalar_scan_jsdoc_comment_text_token(method == 2)
                };
                assert_eq!(kind, expected, "range end {end}, method {method}");
                assert_jsdoc_scanners_match(&actual, &scalar, text);
                if kind == SyntaxKind::EndOfFileToken {
                    break;
                }
                assert!(actual.pos() > old_pos);
            }
        }
    }
}

fn assert_jsdoc_scanners_match(actual: &Scanner<'_>, scalar: &Scanner<'_>, text: &str) {
    assert_eq!(actual.save(), scalar.save(), "{text:?}");
    assert_eq!(actual.token_value(), scalar.token_value(), "{text:?}");
    assert_eq!(actual.token_value_source(), scalar.token_value_source());
    assert_eq!(actual.errors(), scalar.errors());
}

/// A comment is a directive when `@ts-ignore` or `@ts-expect-error` follows
/// nothing but its slashes, asterisks and white space - JavaScript's white
/// space, the characters outside ASCII included - and no other comment is.
#[test]
fn a_directive_follows_only_slashes_asterisks_and_white_space() {
    let kinds = |text: &str| -> Vec<CommentDirectiveKind> {
        directives_of(text)
            .into_iter()
            .map(|directive| directive.kind)
            .collect()
    };
    use CommentDirectiveKind::{ExpectError, Ignore};
    for (text, expected) in [
        ("//@ts-ignore\n", vec![Ignore]),
        ("// \t\u{000B}\u{000C}@ts-expect-error\n", vec![ExpectError]),
        ("//\u{00A0}@ts-ignore\n", vec![Ignore]),
        (
            "//\u{3000}\u{FEFF}\u{2003}@ts-expect-error\n",
            vec![ExpectError],
        ),
        ("// x @ts-ignore\n", vec![]),
        ("//\u{e9}@ts-ignore\n", vec![]),
        ("//\u{200B}@ts-ignore\n", vec![]),
        ("// @ ts-ignore\n", vec![]),
        ("//\n", vec![]),
        ("// */ @ts-ignore\n", vec![]),
        ("/* @ts-ignore */\n", vec![Ignore]),
        ("/*\u{3000}@ts-expect-error */\n", vec![ExpectError]),
        ("/*** @ts-ignore ***/\n", vec![Ignore]),
        ("/* a\n * @ts-ignore */\n", vec![Ignore]),
        ("/* a\n * b @ts-ignore */\n", vec![]),
        ("/**\n * @ts-ignore\n */\n", vec![]),
        ("/* a\n\u{00A0}* @ts-expect-error */\n", vec![ExpectError]),
        ("/**/\n", vec![]),
        (
            "// @ts-ignore\n/* @ts-expect-error */\n// plain\n",
            vec![Ignore, ExpectError],
        ),
    ] {
        assert_eq!(kinds(text), expected, "{text:?}");
    }
}

#[test]
fn skipping_the_first_trivia_byte_preserves_line_breaks_and_token_ranges() {
    for gap in [
        " ", "\n", "\r", "\r\n", "  \n\t", "\u{b}", "\u{c}", "\t \r \n",
    ] {
        for next in ["x", "(", "Ω", ""] {
            let text = format!("x{gap}{next}");
            let mut scanner = Scanner::new(&text, LanguageVariant::Standard);
            assert_eq!(scanner.scan(), SyntaxKind::Identifier);
            let token = scanner.scan();
            let expected = match next {
                "" => SyntaxKind::EndOfFileToken,
                "(" => SyntaxKind::OpenParenToken,
                _ => SyntaxKind::Identifier,
            };
            assert_eq!(token, expected, "{text:?}");
            assert_eq!(scanner.token_start, 1 + gap.len());
            assert_eq!(scanner.pos, text.len());
            assert_eq!(
                scanner
                    .token_flags
                    .contains(TokenFlags::PRECEDING_LINE_BREAK),
                gap.contains(['\r', '\n'])
            );
        }
    }
}

#[test]
fn trivia_classification_does_not_admit_other_controls() {
    for b in 0..=0x20u8 {
        let class = BYTE_CLASS[b as usize];
        match b {
            b'\t' | 0x0b | 0x0c | b' ' => assert_eq!(class, HORIZONTAL),
            b'\n' | b'\r' => assert_eq!(class, LINE_BREAK),
            _ => {
                assert_eq!(class, INVALID_CONTROL);
                let text = format!("{}a", char::from(b));
                let mut scanner = Scanner::new(&text, LanguageVariant::Standard);
                assert_eq!(scanner.scan(), SyntaxKind::Unknown);
                assert_eq!(scanner.scan(), SyntaxKind::Identifier);
            }
        }
    }
}

#[test]
fn single_punctuation_uses_the_token_byte_after_trivia() {
    let mut scanner = Scanner::new(" ( ) , : ; [ ] { } ~ @", LanguageVariant::Standard);
    for expected in [
        SyntaxKind::OpenParenToken,
        SyntaxKind::CloseParenToken,
        SyntaxKind::CommaToken,
        SyntaxKind::ColonToken,
        SyntaxKind::SemicolonToken,
        SyntaxKind::OpenBracketToken,
        SyntaxKind::CloseBracketToken,
        SyntaxKind::OpenBraceToken,
        SyntaxKind::CloseBraceToken,
        SyntaxKind::TildeToken,
        SyntaxKind::AtToken,
    ] {
        assert_eq!(scanner.scan(), expected);
        assert_eq!(scanner.pos(), scanner.token_start() + 1);
    }
    assert_eq!(scanner.scan(), SyntaxKind::EndOfFileToken);
}
