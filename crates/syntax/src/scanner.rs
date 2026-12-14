use crate::parser::JSDocParsingMode;
use crate::{chars, keywords, SyntaxKind};
use rustc_hash::{FxHashMap, FxHasher};
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use tsc_diagnostics::{gen, DiagnosticMessage};
use tsc_types::{JsStr, JsString};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LanguageVariant {
    #[default]
    Standard,
    Jsx,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenRecord {
    pub kind: SyntaxKind,
    /// UTF-16 offsets relative to the text passed to `scan_tokens`.
    pub start: u32,
    /// UTF-16 offsets relative to the text passed to `scan_tokens`.
    pub end: u32,
    pub preceding_line_break: bool,
}

/// A scanner token range in the parser's native UTF-8 byte domain.
///
/// Unlike [`TokenRecord`], this representation does not require constructing
/// a complete UTF-16 offset map. It is intended for consumers which can walk
/// a source file once in lexical order, such as identity-source-map emission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteTokenRecord {
    pub kind: SyntaxKind,
    pub start: u32,
    pub end: u32,
    pub preceding_line_break: bool,
}

/// A single-pass, allocation-free token stream in UTF-8 byte space.
///
/// This is deliberately a stream rather than a reusable token cache. Creating
/// a new stream restarts at the beginning of `text`; callers that process a
/// complete source file should retain and advance one instance.
pub struct ByteTokenIter<'text> {
    scanner: Scanner<'text>,
    finished: bool,
}

impl Iterator for ByteTokenIter<'_> {
    type Item = ByteTokenRecord;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let kind = self.scanner.scan();
        if kind == SyntaxKind::EndOfFileToken {
            self.finished = true;
            return None;
        }
        Some(ByteTokenRecord {
            kind,
            start: u32::try_from(self.scanner.token_start())
                .expect("source token start exceeds u32"),
            end: u32::try_from(self.scanner.pos()).expect("source token end exceeds u32"),
            preceding_line_break: self.scanner.has_preceding_line_break(),
        })
    }
}

/// tsc CommentDirectiveType (8199): the two comment directives the
/// scanner recognizes, `@ts-expect-error` and `@ts-ignore`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommentDirectiveKind {
    ExpectError,
    Ignore,
}

/// tsc CommentDirective: `{ range: { pos, end }, type }` collected by
/// the scanner while skipping comment trivia. Offsets are BYTE
/// positions (node-pos space): `pos` is the matched line's start — the
/// comment's own start for a single-line comment, the LAST line's
/// start for a multi-line comment — and `end` is one past the
/// comment's end (`*/` inclusive; end of text when unterminated).
/// Consumers key on the LINE of `end` (createCommentDirectivesMap
/// 12963), so byte-vs-UTF-16 never matters for suppression.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CommentDirective {
    pub pos: u32,
    pub end: u32,
    pub kind: CommentDirectiveKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Utf16OffsetMap {
    offsets: Vec<(usize, u32)>,
}

impl Utf16OffsetMap {
    fn new(text: &str) -> Self {
        let mut offsets = Vec::with_capacity(text.chars().count() + 1);
        let mut utf16_offset = 0;

        for (byte_offset, ch) in text.char_indices() {
            offsets.push((byte_offset, utf16_offset));
            utf16_offset += ch.len_utf16() as u32;
        }
        offsets.push((text.len(), utf16_offset));

        Self { offsets }
    }

    fn byte_to_utf16(&self, byte_offset: usize) -> u32 {
        self.offsets
            .binary_search_by_key(&byte_offset, |(candidate, _)| *candidate)
            .map(|index| self.offsets[index].1)
            .expect("scanner positions are valid UTF-8 boundaries")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ScanError {
    pub(crate) message: &'static DiagnosticMessage,
    pub(crate) start: usize,
    pub(crate) length: usize,
    pub(crate) args: Vec<String>,
    /// Set at the trivia producer. Other errors belong to the completed
    /// scan/rescan token when the parser drains this record.
    pub(crate) trivia_kind: Option<SyntaxKind>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct TokenFlags(u32);

impl TokenFlags {
    const PRECEDING_LINE_BREAK: Self = Self(1);
    const PRECEDING_JSDOC_COMMENT: Self = Self(2);
    const UNTERMINATED: Self = Self(4);
    const EXTENDED_UNICODE_ESCAPE: Self = Self(8);
    const SCIENTIFIC: Self = Self(16);
    const OCTAL: Self = Self(32);
    const HEX_SPECIFIER: Self = Self(64);
    const BINARY_SPECIFIER: Self = Self(128);
    const OCTAL_SPECIFIER: Self = Self(256);
    const CONTAINS_SEPARATOR: Self = Self(512);
    const UNICODE_ESCAPE: Self = Self(1024);
    const CONTAINS_INVALID_ESCAPE: Self = Self(2048);
    const HEX_ESCAPE: Self = Self(4096);
    const CONTAINS_LEADING_ZERO: Self = Self(8192);
    const CONTAINS_INVALID_SEPARATOR: Self = Self(16384);
    const PRECEDING_JSDOC_LEADING_ASTERISKS: Self = Self(32768);
    const NUMERIC_LITERAL_FLAGS: Self = Self(25584);

    const fn empty() -> Self {
        Self(0)
    }

    const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// tsc scanner.tokenValue: a range of the source text while the value is
/// the text itself (identifiers, keywords, regular expressions, JSX text,
/// strings without escapes, plain decimal integers), or the text cooked into
/// `Scanner::cooked` (escapes, template line ends, canonical numbers). A
/// source range is set, saved and restored without copying the text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct TokenValue {
    start: usize,
    end: usize,
    cooked: bool,
}

/// A source value stores its two offsets directly. A cooked value stores an
/// index into the scanner's immutable snapshot pool; the second word is zero.
/// Snapshots remain reusable in any restore order, including nested lookahead.
/// A state is restored only into the scanner that saved it (the parser's
/// lookahead, tsgo Mark/Rewind): the index means nothing to another scanner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ScannerState {
    end: usize,
    pos: usize,
    full_start_pos: usize,
    token_start: usize,
    token: SyntaxKind,
    value_start: usize,
    value_end: usize,
    value_cooked: bool,
    token_flags: TokenFlags,
    error_len: usize,
    /// tsgo's ScannerState carries the comment directives, so a rewound
    /// speculation drops the directives it scanned.
    comment_directives_len: usize,
}

#[derive(Default)]
struct CookedSnapshots {
    // Hash buckets point into an append-only pool. Collisions are checked by
    // full value/range equality, so neither hashing nor restore order can
    // affect the saved value. Each distinct cooked snapshot is cloned once.
    heads: FxHashMap<u64, usize>,
    values: Vec<CookedSnapshot>,
}

struct CookedSnapshot {
    value: JsString,
    token_value: TokenValue,
    next: Option<usize>,
}

pub(crate) struct Scanner<'text> {
    text: &'text str,
    end: usize,
    pos: usize,
    full_start_pos: usize,
    token_start: usize,
    token: SyntaxKind,
    token_value: TokenValue,
    /// The text of a cooked token value (see [`TokenValue`]), reused from
    /// token to token.
    cooked: JsString,
    // save() takes &self; only the rare cooked-value path accesses this pool.
    cooked_snapshots: Mutex<CookedSnapshots>,
    token_flags: TokenFlags,
    language_variant: LanguageVariant,
    js_doc_parsing_mode: JSDocParsingMode,
    is_typescript_file: bool,
    /// tsgo `skipTrivia`: whether `scan` skips white space, line breaks,
    /// comments and conflict markers, or returns them as trivia tokens.
    skip_trivia: bool,
    errors: Vec<ScanError>,
    /// tsc scanner.skipJsDocLeadingAsterisks. This is a balanced mode
    /// counter rather than speculative scanner state.
    skip_jsdoc_leading_asterisks: u32,
    /// Deliberately NOT captured by save()/restore(): tsc's
    /// speculationHelper rewinds pos/token but leaves appended
    /// commentDirectives in place, so a rewound-then-rescanned comment
    /// appends a duplicate. Harmless: consumers key directives by end
    /// LINE (createCommentDirectivesMap), which deduplicates.
    comment_directives: Vec<CommentDirective>,
}

// The two trivia classes are adjacent so the skip test is one range
// check. Control bytes outside the trivia classes are always invalid.
const HORIZONTAL: u8 = 0;
const LINE_BREAK: u8 = 1;
const INVALID_CONTROL: u8 = 2;

// ASCII dispatch preserves punctuation bytes and folds the common classes.
// Non-ASCII is decoded only by the Unicode worker. Identifier continuation
// uses a separate boolean table so its inner loop is one indexed test.
// Only punctuation whose token never needs lookahead. The comma
// stands for the whole group in the dispatch table.
const SINGLE_PUNCTUATION: u8 = b',';
const SINGLE_TOKEN: [SyntaxKind; 256] = {
    let mut table = [SyntaxKind::Unknown; 256];
    table[b'(' as usize] = SyntaxKind::OpenParenToken;
    table[b')' as usize] = SyntaxKind::CloseParenToken;
    table[b',' as usize] = SyntaxKind::CommaToken;
    table[b':' as usize] = SyntaxKind::ColonToken;
    table[b';' as usize] = SyntaxKind::SemicolonToken;
    table[b'[' as usize] = SyntaxKind::OpenBracketToken;
    table[b']' as usize] = SyntaxKind::CloseBracketToken;
    table[b'{' as usize] = SyntaxKind::OpenBraceToken;
    table[b'}' as usize] = SyntaxKind::CloseBraceToken;
    table[b'~' as usize] = SyntaxKind::TildeToken;
    table[b'@' as usize] = SyntaxKind::AtToken;
    table
};

const BYTE_CLASS: [u8; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        let byte = i as u8;
        table[i] = match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' => b'a',
            b'0'..=b'9' => b'0',
            b' ' | b'\t' | 0x0b | 0x0c => HORIZONTAL,
            b'\n' | b'\r' => LINE_BREAK,
            0x00..=0x1f => INVALID_CONTROL,
            0x80..=0xff => 0x80,
            _ if !matches!(SINGLE_TOKEN[i], SyntaxKind::Unknown) => SINGLE_PUNCTUATION,
            _ => byte,
        };
        i += 1;
    }
    table
};

/// Count skipped ASCII trivia within the scan range. Once a line break has
/// been seen, horizontal and vertical whitespace can share the same test.
#[inline]
fn ascii_trivia_run(bytes: &[u8]) -> (usize, bool) {
    let horizontal = bytes
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t' | 0x0b | 0x0c))
        .unwrap_or(bytes.len());
    if !matches!(bytes.get(horizontal), Some(b'\r' | b'\n')) {
        return (horizontal, false);
    }
    let rest = &bytes[horizontal + 1..];
    let tail = rest
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t'..=b'\r'))
        .unwrap_or(rest.len());
    (horizontal + 1 + tail, true)
}

/// The byte after the last line separator in a comment body, if it has one.
fn multiline_last_line(body: &[u8]) -> Option<usize> {
    memchr::memrchr3_iter(b'\r', b'\n', 0xe2, body).find_map(|index| {
        if body[index] != 0xe2 {
            Some(index + 1)
        } else {
            matches!(body.get(index..index + 3), Some([0xe2, 0x80, 0xa8 | 0xa9]))
                .then_some(index + 3)
        }
    })
}

const IDENTIFIER_PART: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0;
    while i < table.len() {
        table[i] = matches!(BYTE_CLASS[i], b'a' | b'0');
        i += 1;
    }
    table
};

/// The initial letters and digits after an identifier's first byte.
/// Stop on '$' and '_' as well as escapes and non-ASCII. The ordinary
/// identifier loop handles those continuations and the rest of the name.
#[inline]
fn ascii_alphanumeric_run(rest: &[u8]) -> usize {
    const fn repeat(byte: u8) -> u64 {
        u64::from_ne_bytes([byte; 8])
    }

    let (words, tail) = rest.as_chunks::<8>();
    let mut scanned = 0;
    for &word in words {
        let bytes = u64::from_le_bytes(word);
        // Each ASCII lane adds at most 127 to a 7-bit value, so it
        // cannot carry. A non-ASCII byte unconditionally sets its stop
        // bit below, so any carry from it only affects ignored lanes.
        // Fold A-Z onto a-z. For [lo, hi], adding 128 - lo sets bit
        // 7 at lo and adding 127 - hi sets it just above hi.
        let lower = bytes | repeat(32);
        let letters =
            lower.wrapping_add(repeat(128 - b'a')) & !lower.wrapping_add(repeat(127 - b'z'));
        let digits =
            bytes.wrapping_add(repeat(128 - b'0')) & !bytes.wrapping_add(repeat(127 - b'9'));
        let stop = (bytes | !(letters | digits)) & repeat(128);
        if stop != 0 {
            return scanned + stop.trailing_zeros() as usize / 8;
        }
        scanned += word.len();
    }
    for &byte in tail {
        if !byte.is_ascii_alphanumeric() {
            break;
        }
        scanned += 1;
    }
    scanned
}

// Stop ASCII body loops only at bytes which require scanner work. The high
// half stops at a scalar boundary and retains current_char's range semantics.
const fn body_stops(special: &[u8]) -> [bool; 256] {
    let mut table = [false; 256];
    let mut i = 128;
    while i < 256 {
        table[i] = true;
        i += 1;
    }
    i = 0;
    while i < special.len() {
        table[special[i] as usize] = true;
        i += 1;
    }
    table
}
const JSDOC_TEXT_STOPS: [bool; 256] = body_stops(b"\r\n`{@");
const JSDOC_BACKTICK_TEXT_STOPS: [bool; 256] = body_stops(b"\r\n`");
const JSDOC_IDENTIFIER_STOPS: [bool; 256] = {
    let mut stops = [true; 256];
    let mut i = 0;
    while i < 128 {
        stops[i] = !IDENTIFIER_PART[i] && i != b'-' as usize;
        i += 1;
    }
    stops
};
const JSDOC_WHITESPACE_STOPS: [bool; 256] = {
    let mut stops = [true; 256];
    stops[b' ' as usize] = false;
    stops[b'\t' as usize] = false;
    stops[0x0b] = false;
    stops[0x0c] = false;
    stops
};
const LINE_BODY_STOPS: [bool; 256] = body_stops(b"\r\n");
const COMMENT_BODY_STOPS: [bool; 256] = body_stops(b"*\r\n");
const SINGLE_STRING_STOPS: [bool; 256] = body_stops(b"'\\\r\n");
const DOUBLE_STRING_STOPS: [bool; 256] = body_stops(b"\"\\\r\n");
const TEMPLATE_BODY_STOPS: [bool; 256] = body_stops(b"`$\\\r");

impl<'text> Scanner<'text> {
    pub(crate) fn new(text: &'text str, language_variant: LanguageVariant) -> Self {
        Self {
            text,
            end: text.len(),
            pos: 0,
            full_start_pos: 0,
            token_start: 0,
            token: SyntaxKind::Unknown,
            token_value: TokenValue {
                start: 0,
                end: 0,
                cooked: false,
            },
            cooked: JsString::new(),
            cooked_snapshots: Mutex::new(CookedSnapshots::default()),
            token_flags: TokenFlags::empty(),
            language_variant,
            js_doc_parsing_mode: JSDocParsingMode::ParseAll,
            is_typescript_file: true,
            skip_trivia: true,
            errors: Vec::new(),
            skip_jsdoc_leading_asterisks: 0,
            comment_directives: Vec::new(),
        }
    }

    pub(crate) fn text(&self) -> &'text str {
        self.text
    }

    pub(crate) fn set_jsdoc_parsing_mode(
        &mut self,
        mode: JSDocParsingMode,
        is_typescript_file: bool,
    ) {
        self.js_doc_parsing_mode = mode;
        self.is_typescript_file = is_typescript_file;
    }

    /// tsgo `SetSkipTrivia`.
    pub(crate) fn set_skip_trivia(&mut self, skip: bool) {
        self.skip_trivia = skip;
    }

    pub(crate) fn scan(&mut self) -> SyntaxKind {
        self.full_start_pos = self.pos;
        self.token_flags = TokenFlags::empty();
        self.value_clear();

        let bytes = self.text.as_bytes();
        loop {
            if self.pos >= self.end {
                self.token_start = self.pos;
                self.token = SyntaxKind::EndOfFileToken;
                return self.token;
            }
            let mut byte = bytes[self.pos];
            let mut class = BYTE_CLASS[byte as usize];
            if matches!(class, HORIZONTAL | LINE_BREAK) && self.skip_trivia {
                // The leading byte is already classified. Most runs end
                // there, with a printable byte or Unicode immediately
                // following. Only ASCII control bytes or another space
                // can continue the run.
                let rest = &bytes[self.pos + 1..self.end];
                let (more, line_break) = if rest.first().is_some_and(|&b| b <= b' ') {
                    ascii_trivia_run(rest)
                } else {
                    (0, false)
                };
                self.pos += 1 + more;
                if class == LINE_BREAK || line_break {
                    self.token_flags.insert(TokenFlags::PRECEDING_LINE_BREAK);
                }
                if self.pos == self.end {
                    continue;
                }
                byte = bytes[self.pos];
                class = BYTE_CLASS[byte as usize];
            }
            self.token_start = self.pos;
            match class {
                b'a' => return self.scan_identifier(),
                SINGLE_PUNCTUATION => return self.finish_token(SINGLE_TOKEN[byte as usize], 1),
                HORIZONTAL => {
                    self.skip_single_line_whitespace();
                    self.token = SyntaxKind::WhitespaceTrivia;
                    return self.token;
                }
                LINE_BREAK => {
                    self.token_flags.insert(TokenFlags::PRECEDING_LINE_BREAK);
                    self.pos += 1;
                    if byte == b'\r' && bytes.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    self.token = SyntaxKind::NewLineTrivia;
                    return self.token;
                }
                0x80 => {
                    if let Some(kind) = self.scan_non_ascii() {
                        return kind;
                    }
                    continue;
                }

                b'!' => {
                    if self.lookahead_byte(1) == Some(b'=') && self.lookahead_byte(2) == Some(b'=')
                    {
                        return self.finish_token(SyntaxKind::ExclamationEqualsEqualsToken, 3);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::ExclamationEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::ExclamationToken, 1);
                }
                b'"' | b'\'' => return self.scan_string_literal(),
                b'`' => return self.scan_template_token(),
                b'%' => {
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::PercentEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::PercentToken, 1);
                }
                b'&' => {
                    if self.lookahead_byte(1) == Some(b'&') && self.lookahead_byte(2) == Some(b'=')
                    {
                        return self.finish_token(SyntaxKind::AmpersandAmpersandEqualsToken, 3);
                    }
                    if self.lookahead_byte(1) == Some(b'&') {
                        return self.finish_token(SyntaxKind::AmpersandAmpersandToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::AmpersandEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::AmpersandToken, 1);
                }
                b'*' => {
                    if self.lookahead_byte(1) == Some(b'*') && self.lookahead_byte(2) == Some(b'=')
                    {
                        return self.finish_token(SyntaxKind::AsteriskAsteriskEqualsToken, 3);
                    }
                    if self.lookahead_byte(1) == Some(b'*') {
                        return self.finish_token(SyntaxKind::AsteriskAsteriskToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::AsteriskEqualsToken, 2);
                    }
                    self.pos += 1;
                    if self.skip_jsdoc_leading_asterisks != 0
                        && !self
                            .token_flags
                            .contains(TokenFlags::PRECEDING_JSDOC_LEADING_ASTERISKS)
                        && self.token_flags.contains(TokenFlags::PRECEDING_LINE_BREAK)
                    {
                        self.token_flags
                            .insert(TokenFlags::PRECEDING_JSDOC_LEADING_ASTERISKS);
                        continue;
                    }
                    self.token = SyntaxKind::AsteriskToken;
                    return self.token;
                }
                b'+' => {
                    if self.lookahead_byte(1) == Some(b'+') {
                        return self.finish_token(SyntaxKind::PlusPlusToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::PlusEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::PlusToken, 1);
                }
                b'-' => {
                    if self.lookahead_byte(1) == Some(b'-') {
                        return self.finish_token(SyntaxKind::MinusMinusToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::MinusEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::MinusToken, 1);
                }
                b'.' => {
                    if self.byte_at(self.pos + 1).is_some_and(is_ascii_digit) {
                        return self.scan_number_literal();
                    }
                    if self.lookahead_byte(1) == Some(b'.') && self.lookahead_byte(2) == Some(b'.')
                    {
                        return self.finish_token(SyntaxKind::DotDotDotToken, 3);
                    }
                    return self.finish_token(SyntaxKind::DotToken, 1);
                }
                b'/' => {
                    // Comment lookahead deliberately reads beyond scanRange.
                    match self.text.as_bytes().get(self.pos + 1) {
                        Some(b'/') => {
                            self.skip_single_line_comment();
                            if let Some(kind) =
                                self.trivia_token(SyntaxKind::SingleLineCommentTrivia)
                            {
                                return kind;
                            }
                            continue;
                        }
                        Some(b'*') => {
                            if !self.skip_multi_line_comment() && !self.skip_trivia {
                                self.token_flags.insert(TokenFlags::UNTERMINATED);
                            }
                            if let Some(kind) =
                                self.trivia_token(SyntaxKind::MultiLineCommentTrivia)
                            {
                                return kind;
                            }
                            continue;
                        }
                        _ => {}
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::SlashEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::SlashToken, 1);
                }
                b'0' => return self.scan_number_literal(),
                b'<' => {
                    if self.skip_conflict_marker_trivia() {
                        if let Some(kind) = self.trivia_token(SyntaxKind::ConflictMarkerTrivia) {
                            return kind;
                        }
                        continue;
                    }
                    if self.lookahead_byte(1) == Some(b'<') && self.lookahead_byte(2) == Some(b'=')
                    {
                        return self.finish_token(SyntaxKind::LessThanLessThanEqualsToken, 3);
                    }
                    if self.lookahead_byte(1) == Some(b'<') {
                        return self.finish_token(SyntaxKind::LessThanLessThanToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::LessThanEqualsToken, 2);
                    }
                    if self.language_variant == LanguageVariant::Jsx
                        && self.lookahead_byte(1) == Some(b'/')
                        && !(self.lookahead_byte(1) == Some(b'/')
                            && self.lookahead_byte(2) == Some(b'*'))
                    {
                        return self.finish_token(SyntaxKind::LessThanSlashToken, 2);
                    }
                    return self.finish_token(SyntaxKind::LessThanToken, 1);
                }
                b'=' => {
                    if self.skip_conflict_marker_trivia() {
                        if let Some(kind) = self.trivia_token(SyntaxKind::ConflictMarkerTrivia) {
                            return kind;
                        }
                        continue;
                    }
                    if self.lookahead_byte(1) == Some(b'=') && self.lookahead_byte(2) == Some(b'=')
                    {
                        return self.finish_token(SyntaxKind::EqualsEqualsEqualsToken, 3);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::EqualsEqualsToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'>') {
                        return self.finish_token(SyntaxKind::EqualsGreaterThanToken, 2);
                    }
                    return self.finish_token(SyntaxKind::EqualsToken, 1);
                }
                b'>' => {
                    if self.skip_conflict_marker_trivia() {
                        if let Some(kind) = self.trivia_token(SyntaxKind::ConflictMarkerTrivia) {
                            return kind;
                        }
                        continue;
                    }
                    return self.finish_token(SyntaxKind::GreaterThanToken, 1);
                }
                b'?' => {
                    if self.lookahead_byte(1) == Some(b'.')
                        && !self.byte_at(self.pos + 2).is_some_and(is_ascii_digit)
                    {
                        return self.finish_token(SyntaxKind::QuestionDotToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'?') && self.lookahead_byte(2) == Some(b'=')
                    {
                        return self.finish_token(SyntaxKind::QuestionQuestionEqualsToken, 3);
                    }
                    if self.lookahead_byte(1) == Some(b'?') {
                        return self.finish_token(SyntaxKind::QuestionQuestionToken, 2);
                    }
                    return self.finish_token(SyntaxKind::QuestionToken, 1);
                }
                b'^' => {
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::CaretEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::CaretToken, 1);
                }
                b'|' => {
                    if self.skip_conflict_marker_trivia() {
                        if let Some(kind) = self.trivia_token(SyntaxKind::ConflictMarkerTrivia) {
                            return kind;
                        }
                        continue;
                    }
                    if self.lookahead_byte(1) == Some(b'|') && self.lookahead_byte(2) == Some(b'=')
                    {
                        return self.finish_token(SyntaxKind::BarBarEqualsToken, 3);
                    }
                    if self.lookahead_byte(1) == Some(b'|') {
                        return self.finish_token(SyntaxKind::BarBarToken, 2);
                    }
                    if self.lookahead_byte(1) == Some(b'=') {
                        return self.finish_token(SyntaxKind::BarEqualsToken, 2);
                    }
                    return self.finish_token(SyntaxKind::BarToken, 1);
                }
                b'\\' => {
                    if let Some(kind) = self.scan_identifier_escape_start() {
                        return kind;
                    }
                    // tsgo's scanInvalidCharacter (scanner.go:2206-2211)
                    // spans the backslash.
                    self.error_at(self.pos, 1, &gen::Invalid_character);
                }
                b'#' => {
                    // A shebang is skipped even when trivia is not.
                    if self.pos == 0 && self.lookahead_byte(1) == Some(b'!') {
                        self.scan_shebang_trivia();
                        continue;
                    }
                    return self.scan_private_identifier();
                }
                _ => self.error_at(self.pos, 1, &gen::Invalid_character),
            }

            self.pos += 1;
            self.token = SyntaxKind::Unknown;
            return self.token;
        }
    }

    fn skip_single_line_whitespace(&mut self) {
        loop {
            let bytes = self.text.as_bytes();
            while self.pos < self.end && BYTE_CLASS[bytes[self.pos] as usize] == HORIZONTAL {
                self.pos += 1;
            }
            if self.pos < self.end && bytes[self.pos] >= 0x80 {
                if let Some(ch) = self
                    .current_char()
                    .filter(|&ch| is_single_line_whitespace(ch))
                {
                    self.pos += ch.len_utf8();
                    continue;
                }
            }
            break;
        }
    }

    #[cold]
    #[inline(never)]
    fn scan_non_ascii(&mut self) -> Option<SyntaxKind> {
        let Some(ch) = self.current_char() else {
            self.token = SyntaxKind::EndOfFileToken;
            return Some(self.token);
        };
        if is_line_break(ch) {
            self.token_flags.insert(TokenFlags::PRECEDING_LINE_BREAK);
            self.pos += ch.len_utf8();
            return None;
        }
        if is_single_line_whitespace(ch) {
            self.pos += ch.len_utf8();
            // tsgo skips a next line (U+0085) even when trivia is returned.
            if self.skip_trivia || ch == '\u{85}' {
                return None;
            }
            self.skip_single_line_whitespace();
            self.token = SyntaxKind::WhitespaceTrivia;
            return Some(self.token);
        }
        if chars::is_identifier_start(ch) {
            self.value_clear();
            self.pos += ch.len_utf8();
            self.scan_identifier_parts();
            return Some(self.finish_identifier_token());
        }
        if ch == '\u{fffd}' {
            self.error_at(0, 0, &gen::File_appears_to_be_binary);
            self.pos = self.end;
            self.token = SyntaxKind::NonTextFileMarkerTrivia;
        } else {
            self.error_at(self.pos, ch.len_utf8(), &gen::Invalid_character);
            self.pos += ch.len_utf8();
            self.token = SyntaxKind::Unknown;
        }
        Some(self.token)
    }

    pub(crate) fn save(&self) -> ScannerState {
        ScannerState {
            end: self.end,
            pos: self.pos,
            full_start_pos: self.full_start_pos,
            token_start: self.token_start,
            token: self.token,
            value_start: if self.token_value.cooked {
                self.save_cooked_value()
            } else {
                self.token_value.start
            },
            value_end: if self.token_value.cooked {
                0
            } else {
                self.token_value.end
            },
            value_cooked: self.token_value.cooked,
            token_flags: self.token_flags,
            error_len: self.errors.len(),
            comment_directives_len: self.comment_directives.len(),
        }
    }

    pub(crate) fn restore(&mut self, state: ScannerState) {
        self.end = state.end;
        self.pos = state.pos;
        self.full_start_pos = state.full_start_pos;
        self.token_start = state.token_start;
        self.token = state.token;
        if state.value_cooked {
            self.restore_cooked_value(state.value_start);
        } else {
            self.value_source(state.value_start, state.value_end);
        }
        self.token_flags = state.token_flags;
        self.errors.truncate(state.error_len);
        self.comment_directives
            .truncate(state.comment_directives_len);
    }

    #[cold]
    #[inline(never)]
    fn save_cooked_value(&self) -> usize {
        let mut hasher = FxHasher::default();
        self.token_value.hash(&mut hasher);
        self.cooked.as_bytes().hash(&mut hasher);
        let hash = hasher.finish();
        let mut snapshots = self.cooked_snapshots.lock().expect("cooked snapshot lock");
        let head = snapshots.heads.get(&hash).copied();
        let mut next = head;
        while let Some(index) = next {
            let saved = &snapshots.values[index];
            if saved.token_value == self.token_value && saved.value == self.cooked {
                return index;
            }
            next = saved.next;
        }
        let index = snapshots.values.len();
        snapshots.values.push(CookedSnapshot {
            value: self.cooked.clone(),
            token_value: self.token_value,
            next: head,
        });
        snapshots.heads.insert(hash, index);
        index
    }

    #[cold]
    #[inline(never)]
    fn restore_cooked_value(&mut self, index: usize) {
        let saved = &self
            .cooked_snapshots
            .get_mut()
            .expect("cooked snapshot lock")
            .values[index];
        self.cooked.clone_from(&saved.value);
        self.token_value = saved.token_value;
    }

    /// Enter a bounded source range for the parser-owned JSDoc type
    /// parser. The caller saves/restores ScannerState around this
    /// operation, matching tsc scanner.scanRange.
    #[cold]
    #[inline(never)]
    pub(crate) fn reset_range(&mut self, start: usize, end: usize) {
        debug_assert!(start <= end);
        debug_assert!(end <= self.text.len());
        self.end = end;
        self.pos = start;
        self.full_start_pos = start;
        self.token_start = start;
        self.token = SyntaxKind::Unknown;
        self.value_clear();
        self.token_flags = TokenFlags::empty();
    }

    /// tsc setSkipJsDocLeadingAsterisks: callers balance nested enables.
    pub(crate) fn set_skip_jsdoc_leading_asterisks(&mut self, skip: bool) {
        if skip {
            self.skip_jsdoc_leading_asterisks += 1;
        } else {
            debug_assert!(self.skip_jsdoc_leading_asterisks > 0);
            self.skip_jsdoc_leading_asterisks = self.skip_jsdoc_leading_asterisks.saturating_sub(1);
        }
    }

    /// tsgo CanFollowJSDocAt (scanner.go:1392-1398): after an `@` token, a
    /// JSDoc tag starts only before an identifier start, whitespace or a line
    /// break, or at the end of the text.
    pub(crate) fn can_follow_jsdoc_at(&self) -> bool {
        if self.pos >= self.end {
            return true;
        }
        self.text[self.pos..].chars().next().is_none_or(|ch| {
            chars::is_identifier_start(ch) || is_single_line_whitespace(ch) || is_line_break(ch)
        })
    }

    /// tsc scanJSDocCommentTextToken @6.0.3.
    #[cold]
    #[inline(never)]
    pub(crate) fn scan_jsdoc_comment_text_token(&mut self, in_backticks: bool) -> SyntaxKind {
        self.full_start_pos = self.pos;
        self.token_start = self.pos;
        self.token_flags = TokenFlags::empty();
        self.value_clear();
        if self.pos >= self.end {
            self.token = SyntaxKind::EndOfFileToken;
            return self.token;
        }

        let stops = if in_backticks {
            &JSDOC_BACKTICK_TEXT_STOPS
        } else {
            &JSDOC_TEXT_STOPS
        };
        loop {
            self.skip_ascii_body(stops);
            let Some(ch) = self.current_char() else {
                break;
            };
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
            return self.scan_jsdoc_token();
        }
        self.value_source(self.token_start, self.pos);
        self.token = SyntaxKind::JSDocCommentTextToken;
        self.token
    }

    /// tsc scanJsDocToken @6.0.3. Unlike ordinary scan(), whitespace and
    /// newlines are returned because the JSDoc parser owns indentation and
    /// comment text.
    #[cold]
    #[inline(never)]
    pub(crate) fn scan_jsdoc_token(&mut self) -> SyntaxKind {
        self.full_start_pos = self.pos;
        self.token_start = self.pos;
        self.token_flags = TokenFlags::empty();
        self.value_clear();
        let Some(ch) = self.current_char() else {
            self.token = SyntaxKind::EndOfFileToken;
            return self.token;
        };

        if is_single_line_whitespace(ch) {
            self.pos += ch.len_utf8();
            loop {
                self.skip_ascii_body(&JSDOC_WHITESPACE_STOPS);
                let Some(next) = self
                    .current_char()
                    .filter(|&ch| is_single_line_whitespace(ch))
                else {
                    break;
                };
                self.pos += next.len_utf8();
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
            self.pos += ch.len_utf8();
            loop {
                let start = self.pos;
                self.skip_ascii_body(&JSDOC_IDENTIFIER_STOPS);
                if self.token_value.cooked && self.pos > start {
                    self.cooked.push_str(&self.text[start..self.pos]);
                }
                let Some(next) = self.current_char() else {
                    break;
                };
                if chars::is_identifier_part(next) || next == '-' {
                    if self.token_value.cooked {
                        self.cooked.push(next);
                    }
                    self.pos += next.len_utf8();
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

    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    pub(crate) fn full_start_pos(&self) -> usize {
        self.full_start_pos
    }

    pub(crate) fn token(&self) -> SyntaxKind {
        self.token
    }

    pub(crate) fn token_start(&self) -> usize {
        self.token_start
    }

    pub(crate) fn token_value(&self) -> JsStr<'_> {
        if self.token_value.cooked {
            self.cooked.as_js()
        } else {
            JsStr::from(&self.text[self.token_value.start..self.token_value.end])
        }
    }

    /// Byte offsets of the uncooked token value in the parser's source.
    pub(crate) fn token_value_source_range(&self) -> Option<std::ops::Range<usize>> {
        (!self.token_value.cooked).then_some(self.token_value.start..self.token_value.end)
    }

    /// The token's value as a slice of the source, unless an escape (or a
    /// normalization) cooked it. The slice outlives the next token.
    pub(crate) fn token_value_source(&self) -> Option<&'text str> {
        self.token_value_source_range()
            .map(|range| &self.text[range])
    }

    /// The value of a token whose value is Unicode scalars by grammar (an
    /// identifier, number, regular expression, JSX text or JSDoc text): a
    /// source slice needs no UTF-8 check.
    pub(crate) fn token_value_str(&self) -> &str {
        if self.token_value.cooked {
            self.cooked
                .as_str()
                .expect("this token's value is Unicode scalars by grammar")
        } else {
            &self.text[self.token_value.start..self.token_value.end]
        }
    }

    /// The value of a numeric token, which is ASCII.
    fn numeric_token_value(&self) -> &str {
        let text = self.token_value_str();
        debug_assert!(text.is_ascii());
        text
    }

    /// An empty value at the current position.
    #[inline]
    fn value_clear(&mut self) {
        self.value_source(self.pos, self.pos);
    }

    /// The value `text[start..end]`.
    #[inline]
    fn value_source(&mut self, start: usize, end: usize) {
        self.token_value = TokenValue {
            start,
            end,
            cooked: false,
        };
    }

    /// End a source-range value at the current position (a cooked value
    /// holds its text already).
    #[inline]
    fn value_end_here(&mut self) {
        if !self.token_value.cooked {
            self.token_value.end = self.pos;
        }
    }

    /// Turn a source-range value into a cooked one holding the source text
    /// from its start to `until`, before text that differs from the source
    /// (an escape) is appended.
    fn value_cook_until(&mut self, until: usize) {
        if !self.token_value.cooked {
            self.cooked.clear();
            self.cooked
                .push_str(&self.text[self.token_value.start..until]);
            self.token_value.cooked = true;
        }
    }

    /// Close a value at the current position: a source range ends here; a
    /// cooked value appends the source text since `segment_start`.
    fn value_close_segment(&mut self, segment_start: usize) {
        if self.token_value.cooked {
            self.cooked.push_str(&self.text[segment_start..self.pos]);
        } else {
            self.token_value.end = self.pos;
        }
    }

    /// The cooked value `text`.
    fn value_set(&mut self, text: &str) {
        self.value_set_prefixed("", text);
    }

    /// The cooked value `prefix` + `text`.
    fn value_set_prefixed(&mut self, prefix: &str, text: &str) {
        self.cooked.clear();
        self.cooked.push_str(prefix);
        self.cooked.push_str(text);
        self.token_value = TokenValue {
            start: self.pos,
            end: self.pos,
            cooked: true,
        };
    }

    /// Append `ch`, the character at the current position: a source range
    /// that ends here grows over it.
    fn value_push_current(&mut self, ch: char) {
        debug_assert!(self.text[self.pos..].starts_with(ch));
        if self.token_value.cooked {
            self.cooked.push(ch);
        } else if self.token_value.end == self.pos {
            self.token_value.end += ch.len_utf8();
        } else {
            self.value_cook_until(self.token_value.end);
            self.cooked.push(ch);
        }
    }

    /// The cooked value `text`, built elsewhere.
    fn value_set_owned(&mut self, text: JsString) {
        self.cooked = text;
        self.token_value = TokenValue {
            start: self.pos,
            end: self.pos,
            cooked: true,
        };
    }

    /// tsc scanner.getNumericLiteralFlags; every such bit lies below bit 16.
    pub(crate) fn numeric_literal_flags(&self) -> u16 {
        (self.token_flags.0 & TokenFlags::NUMERIC_LITERAL_FLAGS.0) as u16
    }

    /// tsc parseLiteralLikeNode: scanner flags masked with TemplateLiteralLikeFlags,
    /// every one of which lies below bit 16.
    /// Keep valid escape bits too; the factory uses any nonzero bit for ES2018.
    pub(crate) fn template_literal_flags(&self) -> u16 {
        (self.token_flags.0 as i32 & tsc_types::TokenFlags::TEMPLATE_LITERAL_LIKE_FLAGS.bits())
            as u16
    }

    /// tsc getTokenText: the raw source slice of the current token.
    pub(crate) fn token_text(&self) -> &'text str {
        &self.text[self.token_start..self.pos]
    }

    /// tsc isUnterminated.
    pub(crate) fn is_unterminated(&self) -> bool {
        self.token_flags.contains(TokenFlags::UNTERMINATED)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn take_errors(&mut self) -> Vec<ScanError> {
        std::mem::take(&mut self.errors)
    }

    #[inline]
    pub(crate) fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// tsc scanner.getCommentDirectives(), moved (parseSourceFileWorker
    /// hands the collected list to the SourceFile once per parse).
    pub(crate) fn take_comment_directives(&mut self) -> Vec<CommentDirective> {
        std::mem::take(&mut self.comment_directives)
    }

    pub(crate) fn has_preceding_line_break(&self) -> bool {
        self.token_flags.contains(TokenFlags::PRECEDING_LINE_BREAK)
    }

    /// tsc scanner.hasPrecedingJSDocComment.
    pub(crate) fn has_preceding_jsdoc_comment(&self) -> bool {
        self.token_flags
            .contains(TokenFlags::PRECEDING_JSDOC_COMMENT)
    }

    pub(crate) fn has_preceding_jsdoc_leading_asterisks(&self) -> bool {
        self.token_flags
            .contains(TokenFlags::PRECEDING_JSDOC_LEADING_ASTERISKS)
    }

    /// tsc hasUnicodeEscape.
    pub(crate) fn has_unicode_escape(&self) -> bool {
        self.token_flags.contains(TokenFlags::UNICODE_ESCAPE)
    }

    /// tsc TokenFlags.IsInvalid: Octal | ContainsInvalidEscape |
    /// ContainsLeadingZero | ContainsInvalidSeparator.
    pub(crate) fn token_flags_are_invalid(&self) -> bool {
        self.token_flags.0
            & (TokenFlags::OCTAL.0
                | TokenFlags::CONTAINS_INVALID_ESCAPE.0
                | TokenFlags::CONTAINS_LEADING_ZERO.0
                | TokenFlags::CONTAINS_INVALID_SEPARATOR.0)
            != 0
    }

    /// tsc hasExtendedUnicodeEscape.
    pub(crate) fn has_extended_unicode_escape(&self) -> bool {
        self.token_flags
            .contains(TokenFlags::EXTENDED_UNICODE_ESCAPE)
    }

    fn errors(&self) -> &[ScanError] {
        &self.errors
    }

    #[cold]
    #[inline(never)]
    fn scan_shebang_trivia(&mut self) {
        self.skip_to_line_end();
    }

    /// tsc-port: scan @6.0.3 (single-line comment arm)
    /// tsc-hash: 5e22ed053f31e13697554019d0a8c2969d93c82bfb580dab7ac886a6c37c1fc8
    /// tsc-span: _tsc.js:9523-9542
    ///
    /// The comment text from `//` through the line end feeds
    /// appendIfCommentDirective with the single-line directive shape.
    fn skip_single_line_comment(&mut self) {
        self.pos += 2;
        self.skip_to_line_end();
        self.append_if_comment_directive(self.token_start, CommentDirectiveRegEx::SingleLine);
    }

    #[inline]
    fn skip_ascii_body(&mut self, stops: &[bool; 256]) {
        if self.pos >= self.end {
            return;
        }
        let rest = &self.text.as_bytes()[self.pos..self.end];
        self.pos += rest
            .iter()
            .position(|&byte| stops[byte as usize])
            .unwrap_or(rest.len());
    }

    fn skip_to_line_end(&mut self) {
        if self.pos < self.end && self.text.is_char_boundary(self.end) {
            // One pass: the first of `\r`, `\n`, U+2028 and U+2029 ends the
            // line; any other character with an E2 lead byte is stepped over,
            // so a run of separator-ended comments stays linear in the text.
            let bytes = self.text.as_bytes();
            let mut pos = self.pos;
            while let Some(index) = memchr::memchr3(b'\r', b'\n', 0xe2, &bytes[pos..self.end]) {
                pos += index;
                if bytes[pos] != 0xe2
                    || matches!(bytes.get(pos..pos + 3), Some([0xe2, 0x80, 0xa8 | 0xa9]))
                {
                    self.pos = pos;
                    return;
                }
                pos += 1;
            }
            self.pos = self.end;
            return;
        }
        // A scanRange can end inside a scalar. Keep the original bounded
        // decoder's recovery for that unusual range rather than skipping it.
        loop {
            self.skip_ascii_body(&LINE_BODY_STOPS);
            let Some(ch) = self.current_char() else { break };
            if is_line_break(ch) {
                break;
            }
            self.pos += ch.len_utf8();
        }
    }

    /// tsc-port: scan @6.0.3 (multi-line comment arm)
    /// tsc-hash: d6a25c66cf14877d656700d6c7c24f3349a1c7e08a791afba3eb19400e72ae64
    /// tsc-span: _tsc.js:9543-9576
    ///
    /// Only the LAST line of the comment (lastLineStart through the
    /// closing `*/` inclusive) feeds appendIfCommentDirective, with the
    /// multi-line directive shape — a `@ts-ignore` on an interior line
    /// is NOT a directive. The append runs whether or not the comment
    /// closed. A `/**` other than the empty `/**/` also stamps the
    /// ordinary token that follows with PrecedingJSDocComment. Whether the
    /// comment closed.
    #[inline(never)]
    fn skip_multi_line_comment(&mut self) -> bool {
        let mut last_line_start = self.token_start;
        let is_jsdoc =
            self.byte_at(self.pos + 2) == Some(b'*') && self.byte_at(self.pos + 3) != Some(b'/');
        self.pos += 2;

        let mut comment_closed = false;
        if self.pos < self.end && self.text.is_char_boundary(self.end) {
            let body_start = self.pos;
            let bytes = self.text.as_bytes();
            let rest = &bytes[body_start..self.end];
            // Consult the byte outside the range only for a final star.
            let closing = memchr::memmem::find(rest, b"*/").or_else(|| {
                (rest.last() == Some(&b'*') && bytes.get(self.end) == Some(&b'/'))
                    .then_some(rest.len() - 1)
            });
            let body = &rest[..closing.unwrap_or(rest.len())];
            comment_closed = closing.is_some();
            self.pos = closing.map_or(self.end, |index| body_start + index + 2);
            if let Some(offset) = multiline_last_line(body) {
                last_line_start = body_start + offset;
                self.token_flags.insert(TokenFlags::PRECEDING_LINE_BREAK);
            }
        } else {
            while self.pos < self.end {
                self.skip_ascii_body(&COMMENT_BODY_STOPS);
                if self.pos >= self.end {
                    break;
                }
                if self.text.as_bytes()[self.pos] == b'*' && self.starts_with("*/") {
                    self.pos += 2;
                    comment_closed = true;
                    break;
                }

                let ch = self
                    .current_char()
                    .expect("position before end has a UTF-8 scalar");
                self.pos += ch.len_utf8();
                if is_line_break(ch) {
                    last_line_start = self.pos;
                    self.token_flags.insert(TokenFlags::PRECEDING_LINE_BREAK);
                }
            }
        }

        if is_jsdoc && self.should_parse_jsdoc() {
            self.token_flags.insert(TokenFlags::PRECEDING_JSDOC_COMMENT);
        }
        self.append_if_comment_directive(last_line_start, CommentDirectiveRegEx::MultiLine);

        if !comment_closed {
            // tsc: the unterminated-comment error sits at the scan
            // position (end of text), zero width.
            self.unterminated_comment_error();
        }
        comment_closed
    }

    #[cold]
    #[inline(never)]
    fn unterminated_comment_error(&mut self) {
        self.errors.push(ScanError {
            message: &gen::expected,
            start: self.pos,
            length: 0,
            args: Vec::new(),
            trivia_kind: Some(SyntaxKind::MultiLineCommentTrivia),
        });
    }

    /// The trivia token `kind` when trivia is not skipped.
    fn trivia_token(&mut self, kind: SyntaxKind) -> Option<SyntaxKind> {
        (!self.skip_trivia).then(|| {
            self.token = kind;
            kind
        })
    }

    fn should_parse_jsdoc(&self) -> bool {
        match self.js_doc_parsing_mode {
            JSDocParsingMode::ParseAll => true,
            JSDocParsingMode::ParseNone => false,
            JSDocParsingMode::ParseForTypeErrors | JSDocParsingMode::ParseForTypeInfo
                if !self.is_typescript_file =>
            {
                true
            }
            JSDocParsingMode::ParseForTypeInfo => false,
            JSDocParsingMode::ParseForTypeErrors => {
                let text = &self.text[self.full_start_pos..self.pos];
                let bytes = text.as_bytes();
                memchr::memchr_iter(b'@', bytes).any(|index| {
                    let rest = &bytes[index..];
                    rest.get(..4)
                        .is_some_and(|word| word.eq_ignore_ascii_case(b"@see"))
                        || rest
                            .get(..5)
                            .is_some_and(|word| word.eq_ignore_ascii_case(b"@link"))
                })
            }
        }
    }

    /// tsc-port: appendIfCommentDirective @6.0.3
    /// tsc-hash: a6481c583d6596a12ddc3133df3cb45c7a5ba0d02f052fe2b99c130ee2a33587
    /// tsc-span: _tsc.js:10845-10857
    ///
    /// The matched slice runs from `line_start` to the CURRENT scan
    /// position (tsc slices at the call sites and closes over `pos`):
    /// the whole comment for the single-line shape, the last line
    /// incl. `*/` for the multi-line shape. `line_start` doubles as
    /// range.pos.
    #[inline(never)]
    fn append_if_comment_directive(&mut self, line_start: usize, regex: CommentDirectiveRegEx) {
        // A directive is `@ts-...` after nothing but slashes, asterisks and
        // white space. Nearly every comment fails that at its first ordinary
        // byte; only an `@` there, or a byte that may begin a white-space
        // character outside ASCII, needs the test itself.
        let first = self.text.as_bytes()[line_start..self.pos]
            .iter()
            .find(|&&byte| {
                !matches!(
                    byte,
                    b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r' | b'/' | b'*'
                )
            });
        if !matches!(first, Some(&byte) if byte == b'@' || byte >= 0x80) {
            return;
        }
        let comment = &self.text[line_start..self.pos];
        let Some(kind) = get_directive_from_comment(js_trim_start(comment), regex) else {
            return;
        };
        self.comment_directives.push(CommentDirective {
            pos: line_start as u32,
            end: self.pos as u32,
            kind,
        });
    }

    #[inline]
    fn scan_identifier(&mut self) -> SyntaxKind {
        let start = self.pos;
        let rest = &self.text.as_bytes()[start + 1..self.end];
        self.pos = start + 1 + ascii_alphanumeric_run(rest);
        self.value_source(start, self.pos);
        if self
            .byte_at(self.pos)
            .is_some_and(|byte| byte == b'$' || byte == b'_' || byte == b'\\' || byte >= 0x80)
        {
            return self.scan_identifier_tail();
        }
        self.token =
            keywords::keyword_prefix(&self.text.as_bytes()[start..self.end], self.pos - start)
                .unwrap_or(SyntaxKind::Identifier);
        self.token
    }

    #[cold]
    #[inline(never)]
    fn scan_identifier_tail(&mut self) -> SyntaxKind {
        self.scan_identifier_parts();
        self.finish_identifier_token()
    }

    #[cold]
    #[inline(never)]
    fn scan_identifier_escape_start(&mut self) -> Option<SyntaxKind> {
        let start = self.pos;
        let (ch, escape_flag) = self.scan_unicode_escape()?;
        if !chars::is_identifier_start(ch) {
            self.pos = start;
            return None;
        }
        self.token_flags.insert(escape_flag);
        self.cooked.clear();
        self.cooked.push(ch);
        self.token_value = TokenValue {
            start,
            end: start,
            cooked: true,
        };
        self.scan_identifier_parts();
        Some(self.finish_identifier_token())
    }

    fn scan_identifier_parts(&mut self) {
        loop {
            // ASCII identifier parts are the common case: take the whole run
            // as one slice (same bytes as the per-character pushes).
            let run_start = self.pos;
            let bytes = self.text.as_bytes();
            let mut run_end = run_start;
            while run_end < self.end {
                let byte = bytes[run_end];
                if IDENTIFIER_PART[byte as usize] {
                    run_end += 1;
                } else {
                    break;
                }
            }
            if run_end > run_start {
                if self.token_value.cooked {
                    self.cooked.push_str(&self.text[run_start..run_end]);
                }
                self.pos = run_end;
            }
            let Some(byte) = self.byte_at(self.pos) else {
                break;
            };
            if byte < 0x80 && byte != b'\\' {
                break;
            }
            let Some(ch) = self.current_char() else {
                break;
            };
            if chars::is_identifier_part(ch) {
                if self.token_value.cooked {
                    self.cooked.push(ch);
                }
                self.advance_char();
            } else if ch == '\\' {
                let start = self.pos;
                if let Some((ch, escape_flag)) = self.scan_unicode_escape() {
                    if chars::is_identifier_part(ch) {
                        self.token_flags.insert(escape_flag);
                        self.value_cook_until(start);
                        self.cooked.push(ch);
                        continue;
                    }
                }
                self.pos = start;
                break;
            } else {
                break;
            }
        }
    }

    fn finish_identifier_token(&mut self) -> SyntaxKind {
        // Without escapes the value is the source text just consumed, which
        // the keyword lookup reads in place (already valid UTF-8).
        self.value_end_here();
        let kind = if self.token_value.cooked {
            keywords::keyword_kind(
                self.cooked
                    .as_str()
                    .expect("identifier parts are Unicode scalars"),
            )
        } else {
            keywords::keyword_kind(&self.text[self.token_value.start..self.token_value.end])
        };
        self.token = kind.unwrap_or(SyntaxKind::Identifier);
        self.token
    }

    /// tsc scan() hash case: `#` heads a private identifier only when an
    /// identifier (or identifier escape) follows; otherwise it is an
    /// Invalid_character Unknown token. `#!` past position 0 is 18026,
    /// and tsgo's Unknown token covers both characters (scanner.go:912-915).
    #[cold]
    #[inline(never)]
    fn scan_private_identifier(&mut self) -> SyntaxKind {
        let hash_pos = self.pos;
        if hash_pos != 0 && self.byte_at(hash_pos + 1) == Some(b'!') {
            self.error_at(hash_pos, 2, &gen::can_only_be_used_at_the_start_of_a_file);
            self.pos += 2;
            self.token = SyntaxKind::Unknown;
            return self.token;
        }

        self.pos += 1;
        self.value_source(hash_pos, self.pos);

        match self.current_char() {
            Some(ch) if chars::is_identifier_start(ch) => {
                self.advance_char();
                self.scan_identifier_parts();
            }
            Some('\\') => {
                let escape_start = self.pos;
                match self.scan_unicode_escape() {
                    Some((ch, escape_flag)) if chars::is_identifier_start(ch) => {
                        self.token_flags.insert(escape_flag);
                        self.value_cook_until(escape_start);
                        self.cooked.push(ch);
                        self.scan_identifier_parts();
                    }
                    _ => {
                        // tsc: a bare `#` still becomes a PrivateIdentifier
                        // token; only the error is reported.
                        self.pos = escape_start;
                        self.error_at(hash_pos, 1, &gen::Invalid_character);
                    }
                }
            }
            _ => {
                self.error_at(hash_pos, 1, &gen::Invalid_character);
            }
        }

        self.value_end_here();
        self.token = SyntaxKind::PrivateIdentifier;
        self.token
    }

    /// tsc peekUnicodeEscape / peekExtendedUnicodeEscape (_tsc.js:9247-9273):
    /// a peek that never moves `pos` unless the escape is consumed, returning
    /// the cooked character with the token flag the consumer inserts once it
    /// accepts the character (scanIdentifierParts, 9285-9305).
    #[cold]
    #[inline(never)]
    fn scan_unicode_escape(&mut self) -> Option<(char, TokenFlags)> {
        if !self.starts_with("\\u") {
            return None;
        }

        let start = self.pos;
        self.pos += 2;

        let (value, escape_flag) = if self.starts_with("{") {
            self.pos += 1;
            let digits_start = self.pos;
            while self.current_char().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                self.advance_char();
            }
            if self.pos == digits_start || !self.starts_with("}") {
                self.pos = start;
                return None;
            }
            // An overflowing value is simply not an identifier character;
            // the peek leaves pos at the backslash.
            let Ok(value) = u32::from_str_radix(&self.text[digits_start..self.pos], 16) else {
                self.pos = start;
                return None;
            };
            self.pos += 1;
            (value, TokenFlags::EXTENDED_UNICODE_ESCAPE)
        } else {
            if self.pos + 4 > self.end {
                self.pos = start;
                return None;
            }
            let end = self.pos + 4;
            let digits = &self.text[self.pos..end];
            if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                self.pos = start;
                return None;
            }
            self.pos = end;
            (
                u32::from_str_radix(digits, 16).expect("four hexadecimal digits fit in u32"),
                TokenFlags::UNICODE_ESCAPE,
            )
        };

        match char::from_u32(value) {
            // Only a consumer that accepts the character marks the token, so
            // a rejected escape leaves the current token's flags untouched.
            Some(ch) => Some((ch, escape_flag)),
            None => {
                self.pos = start;
                None
            }
        }
    }

    #[inline(never)]
    fn scan_string_literal(&mut self) -> SyntaxKind {
        let quote = self.text.as_bytes()[self.pos];
        self.pos += 1;
        // The source text between the quotes, cooked at the first escape.
        self.value_clear();
        let mut segment_start = self.pos;

        let stops = if quote == b'\'' {
            &SINGLE_STRING_STOPS
        } else {
            &DOUBLE_STRING_STOPS
        };
        loop {
            if self.pos < self.end && self.text.is_char_boundary(self.end) {
                let rest = &self.text.as_bytes()[self.pos..self.end];
                let end = memchr::memchr3(quote, b'\\', b'\n', rest).unwrap_or(rest.len());
                let end = memchr::memchr(b'\r', &rest[..end]).unwrap_or(end);
                self.pos += end;
            } else {
                self.skip_ascii_body(stops);
            }
            let Some(byte) = self.byte_at(self.pos) else {
                self.value_close_segment(segment_start);
                self.token_flags.insert(TokenFlags::UNTERMINATED);
                self.error_at(self.pos, 0, &gen::Unterminated_string_literal);
                break;
            };

            if byte == quote {
                self.value_close_segment(segment_start);
                self.pos += 1;
                break;
            }
            if byte == b'\\' {
                if self.token_value.cooked {
                    self.cooked.push_str(&self.text[segment_start..self.pos]);
                } else {
                    self.value_cook_until(self.pos);
                }
                let escaped = self.scan_escape_sequence(true);
                self.cooked.push_js(escaped.as_js());
                segment_start = self.pos;
                continue;
            }
            if matches!(byte, b'\n' | b'\r') {
                self.value_close_segment(segment_start);
                self.token_flags.insert(TokenFlags::UNTERMINATED);
                self.error_at(self.pos, 0, &gen::Unterminated_string_literal);
                break;
            }
            if byte < 0x80 {
                self.pos += 1;
            } else if let Some(ch) = self.current_char() {
                self.pos += ch.len_utf8();
            } else {
                self.value_close_segment(segment_start);
                self.token_flags.insert(TokenFlags::UNTERMINATED);
                self.error_at(self.pos, 0, &gen::Unterminated_string_literal);
                break;
            }
        }

        self.token = SyntaxKind::StringLiteral;
        self.token
    }

    #[cold]
    #[inline(never)]
    fn scan_escape_sequence(&mut self, report_errors: bool) -> JsString {
        let start = self.pos;
        self.pos += 1;
        if self.pos >= self.end {
            // tsc scanEscapeSequence (_tsc.js:9066-9072) reports the end of
            // text regardless of the report flag; the parser's same-position
            // rule then drops the unterminated-literal error that follows.
            self.error_at(self.pos, 0, &gen::Unexpected_end_of_text);
            return JsString::new();
        }

        let ch = self
            .current_char()
            .expect("escape sequence has a character after backslash");
        self.advance_char();

        match ch {
            '0' => {
                if !self.current_char().is_some_and(|ch| ch.is_ascii_digit()) {
                    return "\0".into();
                }
                self.scan_octal_escape(start, ch, report_errors)
            }
            '1'..='7' => self.scan_octal_escape(start, ch, report_errors),
            '8' | '9' => {
                self.token_flags.insert(TokenFlags::CONTAINS_INVALID_ESCAPE);
                if report_errors {
                    self.error_at_with_args(
                        start,
                        self.pos - start,
                        &gen::Escape_sequence_0_is_not_allowed,
                        vec![self.text[start..self.pos].to_owned()],
                    );
                    ch.to_string().into()
                } else {
                    self.text[start..self.pos].into()
                }
            }
            'b' => "\u{0008}".into(),
            't' => "\t".into(),
            'n' => "\n".into(),
            'v' => "\u{000b}".into(),
            'f' => "\u{000c}".into(),
            'r' => "\r".into(),
            '\'' => "'".into(),
            '"' => "\"".into(),
            'u' => {
                if self.starts_with("{") {
                    self.pos = start;
                    return self.scan_extended_unicode_escape(report_errors);
                }
                let digits_start = self.pos;
                for _ in 0..4 {
                    if !self.current_char().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                        self.token_flags.insert(TokenFlags::CONTAINS_INVALID_ESCAPE);
                        if report_errors {
                            self.error_at(self.pos, 0, &gen::Hexadecimal_digit_expected);
                        }
                        return self.text[start..self.pos].into();
                    }
                    self.advance_char();
                }
                self.token_flags.insert(TokenFlags::UNICODE_ESCAPE);
                let value =
                    u32::from_str_radix(&self.text[digits_start..self.pos], 16).unwrap_or(0xfffd);
                JsString::from_code_point(value)
            }
            'x' => {
                let digits_start = self.pos;
                for _ in 0..2 {
                    if !self.current_char().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                        self.token_flags.insert(TokenFlags::CONTAINS_INVALID_ESCAPE);
                        if report_errors {
                            self.error_at(self.pos, 0, &gen::Hexadecimal_digit_expected);
                        }
                        return self.text[start..self.pos].into();
                    }
                    self.advance_char();
                }
                self.token_flags.insert(TokenFlags::HEX_ESCAPE);
                let value =
                    u32::from_str_radix(&self.text[digits_start..self.pos], 16).unwrap_or(0xfffd);
                JsString::from_code_point(value)
            }
            '\r' => {
                if self.current_char() == Some('\n') {
                    self.advance_char();
                }
                JsString::new()
            }
            '\n' | '\u{2028}' | '\u{2029}' => JsString::new(),
            _ => ch.to_string().into(),
        }
    }

    #[cold]
    #[inline(never)]
    fn scan_octal_escape(&mut self, start: usize, first: char, report_errors: bool) -> JsString {
        if self.current_char().is_some_and(is_octal_digit) {
            self.advance_char();
        }
        if matches!(first, '0'..='3') && self.current_char().is_some_and(is_octal_digit) {
            self.advance_char();
        }

        self.token_flags.insert(TokenFlags::CONTAINS_INVALID_ESCAPE);
        if report_errors {
            let value = u32::from_str_radix(&self.text[start + 1..self.pos], 8)
                .expect("octal escape consists of one to three octal digits");
            self.error_at_with_args(
                start,
                self.pos - start,
                &gen::Octal_escape_sequences_are_not_allowed_Use_the_syntax_0,
                vec![format!("\\x{value:02x}")],
            );
            JsString::from_code_point(value)
        } else {
            self.text[start..self.pos].into()
        }
    }

    #[cold]
    #[inline(never)]
    fn scan_extended_unicode_escape(&mut self, report: bool) -> JsString {
        let start = self.pos;
        self.pos += 3;
        let escaped_start = self.pos;

        while self.current_char().is_some_and(|ch| ch.is_ascii_hexdigit()) {
            self.advance_char();
        }
        let value_text = &self.text[escaped_start..self.pos];
        // tsc parseInt (_tsc.js:9214-9220): a digit string that overflows is
        // still a value, one above 0x10FFFF (9221-9226), not a missing one.
        let value = if value_text.is_empty() {
            None
        } else {
            Some(u32::from_str_radix(value_text, 16).unwrap_or(u32::MAX))
        };

        let mut invalid = false;
        if value.is_none() {
            if report {
                self.error_at(self.pos, 0, &gen::Hexadecimal_digit_expected);
            }
            invalid = true;
        } else if value.is_some_and(|value| value > 0x10ffff) {
            if report {
                self.error_at(
                    escaped_start,
                    self.pos - escaped_start,
                    &gen::An_extended_Unicode_escape_value_must_be_between_0x0_and_0x10FFFF_inclusive,
                );
            }
            invalid = true;
        }

        if self.pos >= self.end {
            if report {
                self.error_at(self.pos, 0, &gen::Unexpected_end_of_text);
            }
            invalid = true;
        } else if self.starts_with("}") {
            self.pos += 1;
        } else {
            if report {
                self.error_at(self.pos, 0, &gen::Unterminated_Unicode_escape_sequence);
            }
            invalid = true;
        }

        if invalid {
            self.token_flags.insert(TokenFlags::CONTAINS_INVALID_ESCAPE);
            return self.text[start..self.pos].into();
        }

        self.token_flags.insert(TokenFlags::EXTENDED_UNICODE_ESCAPE);
        JsString::from_code_point(value.expect("valid extended escape has a value"))
    }

    #[cold]
    #[inline(never)]
    fn scan_template_token(&mut self) -> SyntaxKind {
        self.scan_template_and_set_token_value(false)
    }

    #[cold]
    #[inline(never)]
    fn scan_template_and_set_token_value(
        &mut self,
        should_emit_invalid_escape_error: bool,
    ) -> SyntaxKind {
        let started_with_backtick = self.byte_at(self.pos) == Some(b'`');
        self.pos += 1;
        let mut segment_start = self.pos;
        // Built in the cooked buffer, whose room is reused.
        let mut contents = std::mem::take(&mut self.cooked);
        contents.clear();

        let token = loop {
            self.skip_ascii_body(&TEMPLATE_BODY_STOPS);
            if self.pos >= self.end {
                contents.push_str(&self.text[segment_start..self.pos]);
                self.token_flags.insert(TokenFlags::UNTERMINATED);
                self.error_at(self.pos, 0, &gen::Unterminated_template_literal);
                break if started_with_backtick {
                    SyntaxKind::NoSubstitutionTemplateLiteral
                } else {
                    SyntaxKind::TemplateTail
                };
            }

            let ch = self
                .current_char()
                .expect("position before end has a UTF-8 scalar");
            if ch == '`' {
                contents.push_str(&self.text[segment_start..self.pos]);
                self.pos += 1;
                break if started_with_backtick {
                    SyntaxKind::NoSubstitutionTemplateLiteral
                } else {
                    SyntaxKind::TemplateTail
                };
            }
            if self.starts_with("${") {
                contents.push_str(&self.text[segment_start..self.pos]);
                self.pos += 2;
                break if started_with_backtick {
                    SyntaxKind::TemplateHead
                } else {
                    SyntaxKind::TemplateMiddle
                };
            }
            if ch == '\\' {
                contents.push_str(&self.text[segment_start..self.pos]);
                let escaped = self.scan_escape_sequence(should_emit_invalid_escape_error);
                contents.push_js(escaped.as_js());
                segment_start = self.pos;
                continue;
            }
            if ch == '\r' {
                contents.push_str(&self.text[segment_start..self.pos]);
                self.pos += 1;
                if self.byte_at(self.pos) == Some(b'\n') {
                    self.pos += 1;
                }
                contents.push('\n');
                segment_start = self.pos;
                continue;
            }

            self.pos += ch.len_utf8();
        };

        self.value_set_owned(contents);
        self.token = token;
        self.token
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_template_token(&mut self, is_tagged_template: bool) -> SyntaxKind {
        self.pos = self.token_start;
        self.token = self.scan_template_and_set_token_value(!is_tagged_template);
        self.token
    }

    pub(crate) fn re_scan_greater_token(&mut self) -> SyntaxKind {
        if self.token == SyntaxKind::GreaterThanToken {
            if self.byte_at(self.pos) == Some(b'>') {
                if self.byte_at(self.pos + 1) == Some(b'>') {
                    if self.byte_at(self.pos + 2) == Some(b'=') {
                        self.pos += 3;
                        self.token = SyntaxKind::GreaterThanGreaterThanGreaterThanEqualsToken;
                        return self.token;
                    }
                    self.pos += 2;
                    self.token = SyntaxKind::GreaterThanGreaterThanGreaterThanToken;
                    return self.token;
                }
                if self.byte_at(self.pos + 1) == Some(b'=') {
                    self.pos += 2;
                    self.token = SyntaxKind::GreaterThanGreaterThanEqualsToken;
                    return self.token;
                }
                self.pos += 1;
                self.token = SyntaxKind::GreaterThanGreaterThanToken;
                return self.token;
            }
            if self.byte_at(self.pos) == Some(b'=') {
                self.pos += 1;
                self.token = SyntaxKind::GreaterThanEqualsToken;
                return self.token;
            }
        }
        self.token
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_slash_token(&mut self, _report_errors: bool) -> SyntaxKind {
        if !matches!(
            self.token,
            SyntaxKind::SlashToken | SyntaxKind::SlashEqualsToken
        ) {
            return self.token;
        }

        let start_of_regexp_body = self.token_start + 1;
        self.pos = start_of_regexp_body;
        let mut in_escape = false;
        let mut in_character_class = false;

        loop {
            let Some(ch) = self.current_char() else {
                self.token_flags.insert(TokenFlags::UNTERMINATED);
                break;
            };
            if is_line_break(ch) {
                self.token_flags.insert(TokenFlags::UNTERMINATED);
                break;
            }
            if in_escape {
                in_escape = false;
            } else if ch == '/' && !in_character_class {
                break;
            } else if ch == '[' {
                in_character_class = true;
            } else if ch == '\\' {
                in_escape = true;
            } else if ch == ']' {
                in_character_class = false;
            }
            self.advance_char();
        }

        let end_of_regexp_body = self.pos;
        if self.token_flags.contains(TokenFlags::UNTERMINATED) {
            self.pos = self.regex_unterminated_error_end(start_of_regexp_body, end_of_regexp_body);
            self.error_at(
                self.token_start,
                self.pos - self.token_start,
                &gen::Unterminated_regular_expression_literal,
            );
        } else {
            self.pos += 1;
            while let Some(ch) = self.current_char() {
                if !chars::is_identifier_part(ch) {
                    break;
                }
                self.advance_char();
            }
        }

        self.value_source(self.token_start, self.pos);
        self.token = SyntaxKind::RegularExpressionLiteral;
        self.token
    }

    #[cold]
    #[inline(never)]
    fn regex_unterminated_error_end(&self, start: usize, end: usize) -> usize {
        let mut pos = start;
        let mut in_escape = false;
        let mut character_class_depth = 0_u32;
        let mut in_decimal_quantifier = false;
        let mut group_depth = 0_u32;

        while pos < end {
            let ch = self.text[pos..]
                .chars()
                .next()
                .expect("regex recovery stays on UTF-8 boundaries");
            if in_escape {
                in_escape = false;
            } else if ch == '\\' {
                in_escape = true;
            } else if ch == '[' {
                character_class_depth += 1;
            } else if ch == ']' && character_class_depth > 0 {
                character_class_depth -= 1;
            } else if character_class_depth == 0 {
                if ch == '{' {
                    in_decimal_quantifier = true;
                } else if ch == '}' && in_decimal_quantifier {
                    in_decimal_quantifier = false;
                } else if !in_decimal_quantifier {
                    if ch == '(' {
                        group_depth += 1;
                    } else if ch == ')' && group_depth > 0 {
                        group_depth -= 1;
                    } else if matches!(ch, ')' | ']' | '}') {
                        break;
                    }
                }
            }
            pos += ch.len_utf8();
        }

        while pos > self.token_start {
            let Some((previous_pos, ch)) = self.text[..pos].char_indices().next_back() else {
                break;
            };
            if is_whitespace_like(ch) || ch == ';' {
                pos = previous_pos;
            } else {
                break;
            }
        }
        pos
    }

    /// tsc resetTokenState: reposition for a fresh scan (reparse paths).
    /// tsgo `ResetPos`: the positions only (the token stays).
    pub(crate) fn reset_pos(&mut self, pos: usize) {
        self.pos = pos;
        self.full_start_pos = pos;
        self.token_start = pos;
    }

    pub(crate) fn reset_token_state(&mut self, pos: usize) {
        self.pos = pos;
        self.full_start_pos = pos;
        self.token_start = pos;
        self.token = SyntaxKind::Unknown;
        self.value_clear();
        self.token_flags = TokenFlags::empty();
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_less_than_token(&mut self) -> SyntaxKind {
        if self.token == SyntaxKind::LessThanLessThanToken {
            self.pos = self.token_start + 1;
            self.token = SyntaxKind::LessThanToken;
        }
        self.token
    }

    /// tsc reScanAsteriskEqualsToken: `*=` becomes `*` (consumed by the
    /// caller as a JSDoc all-type) with the scanner repositioned on the `=`.
    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_asterisk_equals_token(&mut self) -> SyntaxKind {
        debug_assert_eq!(
            self.token,
            SyntaxKind::AsteriskEqualsToken,
            "'re_scan_asterisk_equals_token' should only be called on a '*='"
        );
        self.pos = self.token_start + 1;
        self.token = SyntaxKind::EqualsToken;
        self.token
    }

    /// tsc reScanQuestionToken: `??` split so the first `?` can head a
    /// JSDoc unknown/nullable type.
    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_question_token(&mut self) -> SyntaxKind {
        debug_assert_eq!(
            self.token,
            SyntaxKind::QuestionQuestionToken,
            "'re_scan_question_token' should only be called on a '??'"
        );
        self.pos = self.token_start + 1;
        self.token = SyntaxKind::QuestionToken;
        self.token
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_hash_token(&mut self) -> SyntaxKind {
        if self.token == SyntaxKind::PrivateIdentifier {
            self.pos = self.token_start + 1;
            self.token = SyntaxKind::HashToken;
        }
        self.token
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn scan_jsx_token(&mut self, allow_multiline_jsx_text: bool) -> SyntaxKind {
        self.full_start_pos = self.pos;
        self.token_start = self.pos;

        let Some(ch) = self.current_char() else {
            self.token = SyntaxKind::EndOfFileToken;
            return self.token;
        };

        if ch == '<' {
            if self.byte_at(self.pos + 1) == Some(b'/') {
                self.pos += 2;
                self.token = SyntaxKind::LessThanSlashToken;
                return self.token;
            }
            self.pos += 1;
            self.token = SyntaxKind::LessThanToken;
            return self.token;
        }

        if ch == '{' {
            self.pos += 1;
            self.token = SyntaxKind::OpenBraceToken;
            return self.token;
        }

        let mut first_non_whitespace = 0_isize;
        while let Some(ch) = self.current_char() {
            if ch == '{' {
                break;
            }
            if ch == '<' {
                // tsgo (scanner/scanner.go:1277-1283): a conflict marker in
                // JSX text is its own token.
                if is_conflict_marker_trivia(self.text, self.pos) {
                    self.report_conflict_marker();
                    self.pos = scan_conflict_marker_trivia(self.text, self.pos);
                    self.token = SyntaxKind::ConflictMarkerTrivia;
                    return self.token;
                }
                break;
            }
            if ch == '>' {
                self.error_at(self.pos, 1, &gen::Unexpected_token_Did_you_mean_or_gt);
            }
            if ch == '}' {
                self.error_at(self.pos, 1, &gen::Unexpected_token_Did_you_mean_or_rbrace);
            }
            if is_line_break(ch) && first_non_whitespace == 0 {
                first_non_whitespace = -1;
            } else if !allow_multiline_jsx_text && is_line_break(ch) && first_non_whitespace > 0 {
                break;
            } else if !is_whitespace_like(ch) {
                first_non_whitespace = self.pos as isize;
            }
            self.advance_char();
        }

        self.value_source(self.full_start_pos, self.pos);
        self.token = if first_non_whitespace == -1 {
            SyntaxKind::JsxTextAllWhiteSpaces
        } else {
            SyntaxKind::JsxText
        };
        self.token
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_jsx_token(&mut self, allow_multiline_jsx_text: bool) -> SyntaxKind {
        self.pos = self.full_start_pos;
        self.token_start = self.full_start_pos;
        self.scan_jsx_token(allow_multiline_jsx_text)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn scan_jsx_identifier(&mut self) -> SyntaxKind {
        if !token_is_identifier_or_keyword(self.token) {
            return self.token;
        }

        while self.pos < self.end {
            if self.byte_at(self.pos) == Some(b'-') {
                if self.token_value.cooked {
                    self.cooked.push('-');
                }
                self.pos += 1;
                continue;
            }

            let old_pos = self.pos;
            self.scan_identifier_parts();
            if self.pos == old_pos {
                break;
            }
        }

        self.finish_identifier_token()
    }

    /// tsgo `ReScanJsxAttributeValue`.
    #[cold]
    #[inline(never)]
    pub(crate) fn re_scan_jsx_attribute_value(&mut self) -> SyntaxKind {
        self.pos = self.full_start_pos;
        self.token_start = self.full_start_pos;
        self.scan_jsx_attribute_value()
    }

    /// tsgo ScanJsxAttributeValue (scanner.go:1330-1347): whitespace and line
    /// breaks between `=` and the value are skipped, so the token starts at
    /// the opening quote and a quoted value may span lines.
    #[cold]
    #[inline(never)]
    pub(crate) fn scan_jsx_attribute_value(&mut self) -> SyntaxKind {
        self.full_start_pos = self.pos;
        while let Some(ch) = self.current_char() {
            if !is_whitespace_like(ch) {
                break;
            }
            self.advance_char();
        }
        self.token_start = self.pos;
        match self.current_char() {
            Some('"' | '\'') => self.scan_jsx_attribute_string(),
            _ => self.scan(),
        }
    }

    #[cold]
    #[inline(never)]
    fn scan_jsx_attribute_string(&mut self) -> SyntaxKind {
        let quote = self
            .current_char()
            .expect("JSX attribute string starts at a quote");
        self.advance_char();
        let segment_start = self.pos;

        while let Some(ch) = self.current_char() {
            if ch == quote {
                self.value_source(segment_start, self.pos);
                self.advance_char();
                self.token = SyntaxKind::StringLiteral;
                return self.token;
            }
            self.advance_char();
        }

        self.value_source(segment_start, self.pos);
        self.token_flags.insert(TokenFlags::UNTERMINATED);
        self.error_at(self.pos, 0, &gen::Unterminated_string_literal);
        self.token = SyntaxKind::StringLiteral;
        self.token
    }

    #[inline(never)]
    fn scan_number_literal(&mut self) -> SyntaxKind {
        let start = self.pos;

        if self.byte_at(self.pos) == Some(b'0')
            && self.pos + 2 < self.end
            && matches!(self.byte_at(self.pos + 1), Some(b'x' | b'X'))
        {
            self.pos += 2;
            let digits = self.scan_hex_digits(1, true, true);
            if digits.is_empty() {
                self.error_at(self.pos, 0, &gen::Hexadecimal_digit_expected);
            }
            self.value_set_prefixed("0x", if digits.is_empty() { "0" } else { &digits });
            self.token_flags.insert(TokenFlags::HEX_SPECIFIER);
            return self.check_big_int_suffix();
        }
        if self.byte_at(self.pos) == Some(b'0')
            && self.pos + 2 < self.end
            && matches!(self.byte_at(self.pos + 1), Some(b'b' | b'B'))
        {
            self.pos += 2;
            let digits = self.scan_binary_or_octal_digits(2);
            if digits.is_empty() {
                self.error_at(self.pos, 0, &gen::Binary_digit_expected);
            }
            self.value_set_prefixed("0b", if digits.is_empty() { "0" } else { &digits });
            self.token_flags.insert(TokenFlags::BINARY_SPECIFIER);
            return self.check_big_int_suffix();
        }
        if self.byte_at(self.pos) == Some(b'0')
            && self.pos + 2 < self.end
            && matches!(self.byte_at(self.pos + 1), Some(b'o' | b'O'))
        {
            self.pos += 2;
            let digits = self.scan_binary_or_octal_digits(8);
            if digits.is_empty() {
                self.error_at(self.pos, 0, &gen::Octal_digit_expected);
            }
            self.value_set_prefixed("0o", if digits.is_empty() { "0" } else { &digits });
            self.token_flags.insert(TokenFlags::OCTAL_SPECIFIER);
            return self.check_big_int_suffix();
        }

        self.scan_number(start)
    }

    #[inline(never)]
    fn scan_number(&mut self, start: usize) -> SyntaxKind {
        let main_fragment = if self.byte_at(self.pos) == Some(b'0') {
            self.pos += 1;
            if self.byte_at(self.pos) == Some(b'_') {
                self.token_flags.insert(TokenFlags::CONTAINS_SEPARATOR);
                self.token_flags
                    .insert(TokenFlags::CONTAINS_INVALID_SEPARATOR);
                self.error_at(self.pos, 1, &gen::Numeric_separators_are_not_allowed_here);
                self.pos -= 1;
                self.scan_number_fragment()
            } else {
                let (digits, is_octal) = self.scan_digits();
                if !is_octal {
                    self.token_flags.insert(TokenFlags::CONTAINS_LEADING_ZERO);
                    std::borrow::Cow::Owned(js_number_to_string(digits))
                } else if digits.is_empty() {
                    std::borrow::Cow::Borrowed("0")
                } else {
                    let value = trim_leading_zeroes(digits);
                    self.value_set(&radix_digits_to_decimal_string(value, 8));
                    self.token_flags.insert(TokenFlags::OCTAL);
                    let with_minus = self.token == SyntaxKind::MinusToken;
                    let error_start = if with_minus {
                        start.saturating_sub(1)
                    } else {
                        start
                    };
                    let arg = format!("{}0o{}", if with_minus { "-" } else { "" }, value);
                    self.error_at_with_args(
                        error_start,
                        self.pos - error_start,
                        &gen::Octal_literals_are_not_allowed_Use_the_syntax_0,
                        vec![arg],
                    );
                    self.token = SyntaxKind::NumericLiteral;
                    return self.token;
                }
            }
        } else {
            self.scan_number_fragment()
        };

        let mut decimal_fragment = None;
        if self.byte_at(self.pos) == Some(b'.') {
            self.pos += 1;
            decimal_fragment = Some(self.scan_number_fragment());
        }

        let mut end = self.pos;
        let mut scientific_fragment = None;
        if matches!(self.byte_at(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            self.token_flags.insert(TokenFlags::SCIENTIFIC);
            if matches!(self.byte_at(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let pre_numeric_part = self.pos;
            let final_fragment = self.scan_number_fragment();
            if final_fragment.is_empty() {
                self.error_at(self.pos, 0, &gen::Digit_expected);
            } else {
                scientific_fragment = Some(format!(
                    "{}{}",
                    &self.text[end..pre_numeric_part],
                    final_fragment
                ));
                end = self.pos;
            }
        }

        // Without separators the literal is its source text.
        let result = if self.token_flags.contains(TokenFlags::CONTAINS_SEPARATOR) {
            let mut result = main_fragment.into_owned();
            if let Some(fragment) = &decimal_fragment {
                result.push('.');
                result.push_str(fragment);
            }
            if let Some(fragment) = &scientific_fragment {
                result.push_str(fragment);
            }
            std::borrow::Cow::Owned(result)
        } else {
            std::borrow::Cow::Borrowed(&self.text[start..end])
        };

        if self.token_flags.contains(TokenFlags::CONTAINS_LEADING_ZERO) {
            self.error_at(
                start,
                end.saturating_sub(start),
                &gen::Decimals_with_leading_zeros_are_not_allowed,
            );
            self.value_set(&js_number_to_string(&result));
            self.token = SyntaxKind::NumericLiteral;
            return self.token;
        }

        if decimal_fragment.is_some() || self.token_flags.contains(TokenFlags::SCIENTIFIC) {
            let is_scientific =
                decimal_fragment.is_none() && self.token_flags.contains(TokenFlags::SCIENTIFIC);
            self.check_for_identifier_start_after_numeric_literal(start, is_scientific);
            self.value_set(&js_number_to_string(&result));
            self.token = SyntaxKind::NumericLiteral;
            return self.token;
        }

        match result {
            std::borrow::Cow::Borrowed(_) => self.value_source(start, end),
            std::borrow::Cow::Owned(text) => self.value_set(&text),
        }
        let token = self.check_big_int_suffix();
        self.check_for_identifier_start_after_numeric_literal(start, false);
        token
    }

    fn scan_number_fragment(&mut self) -> std::borrow::Cow<'text, str> {
        let mut start = self.pos;
        let mut allow_separator = false;
        let mut is_previous_token_separator = false;
        let mut result: Option<String> = None;

        loop {
            match self.byte_at(self.pos) {
                Some(b'_') => {
                    self.token_flags.insert(TokenFlags::CONTAINS_SEPARATOR);
                    if allow_separator {
                        allow_separator = false;
                        is_previous_token_separator = true;
                        result
                            .get_or_insert_with(String::new)
                            .push_str(&self.text[start..self.pos]);
                    } else {
                        self.token_flags
                            .insert(TokenFlags::CONTAINS_INVALID_SEPARATOR);
                        let message = if is_previous_token_separator {
                            &gen::Multiple_consecutive_numeric_separators_are_not_permitted
                        } else {
                            &gen::Numeric_separators_are_not_allowed_here
                        };
                        self.error_at(self.pos, 1, message);
                    }
                    self.pos += 1;
                    start = self.pos;
                }
                Some(byte) if byte.is_ascii_digit() => {
                    allow_separator = true;
                    is_previous_token_separator = false;
                    self.pos += 1;
                }
                _ => break,
            }
        }

        if self.pos > 0 && self.byte_at(self.pos - 1) == Some(b'_') {
            self.token_flags
                .insert(TokenFlags::CONTAINS_INVALID_SEPARATOR);
            self.error_at(
                self.pos - 1,
                1,
                &gen::Numeric_separators_are_not_allowed_here,
            );
        }
        match result {
            Some(mut result) => {
                result.push_str(&self.text[start..self.pos]);
                std::borrow::Cow::Owned(result)
            }
            None => std::borrow::Cow::Borrowed(&self.text[start..self.pos]),
        }
    }

    fn scan_digits(&mut self) -> (&'text str, bool) {
        let start = self.pos;
        let mut is_octal = true;
        while let Some(byte) = self.byte_at(self.pos) {
            if !byte.is_ascii_digit() {
                break;
            }
            if !matches!(byte, b'0'..=b'7') {
                is_octal = false;
            }
            self.pos += 1;
        }
        (&self.text[start..self.pos], is_octal)
    }

    #[cold]
    #[inline(never)]
    fn scan_hex_digits(
        &mut self,
        min_count: usize,
        scan_as_many_as_possible: bool,
        can_have_separators: bool,
    ) -> String {
        let mut value = String::new();
        let mut allow_separator = false;
        let mut is_previous_token_separator = false;

        while value.len() < min_count || scan_as_many_as_possible {
            let Some(byte) = self.byte_at(self.pos) else {
                break;
            };
            if can_have_separators && byte == b'_' {
                self.token_flags.insert(TokenFlags::CONTAINS_SEPARATOR);
                if allow_separator {
                    allow_separator = false;
                    is_previous_token_separator = true;
                } else {
                    let message = if is_previous_token_separator {
                        &gen::Multiple_consecutive_numeric_separators_are_not_permitted
                    } else {
                        &gen::Numeric_separators_are_not_allowed_here
                    };
                    self.error_at(self.pos, 1, message);
                }
                self.pos += 1;
                continue;
            }

            allow_separator = can_have_separators;
            let lower = byte.to_ascii_lowercase();
            if !lower.is_ascii_hexdigit() {
                break;
            }
            value.push(lower as char);
            self.pos += 1;
            is_previous_token_separator = false;
        }

        if value.len() < min_count {
            value.clear();
        }
        if self.pos > 0 && self.byte_at(self.pos - 1) == Some(b'_') {
            self.error_at(
                self.pos - 1,
                1,
                &gen::Numeric_separators_are_not_allowed_here,
            );
        }
        value
    }

    #[cold]
    #[inline(never)]
    fn scan_binary_or_octal_digits(&mut self, base: u8) -> String {
        let mut value = String::new();
        let mut separator_allowed = false;
        let mut is_previous_token_separator = false;

        while let Some(byte) = self.byte_at(self.pos) {
            if byte == b'_' {
                self.token_flags.insert(TokenFlags::CONTAINS_SEPARATOR);
                if separator_allowed {
                    separator_allowed = false;
                    is_previous_token_separator = true;
                } else {
                    let message = if is_previous_token_separator {
                        &gen::Multiple_consecutive_numeric_separators_are_not_permitted
                    } else {
                        &gen::Numeric_separators_are_not_allowed_here
                    };
                    self.error_at(self.pos, 1, message);
                }
                self.pos += 1;
                continue;
            }

            separator_allowed = true;
            if !byte.is_ascii_digit() || byte - b'0' >= base {
                break;
            }
            value.push(byte as char);
            self.pos += 1;
            is_previous_token_separator = false;
        }

        if self.pos > 0 && self.byte_at(self.pos - 1) == Some(b'_') {
            self.error_at(
                self.pos - 1,
                1,
                &gen::Numeric_separators_are_not_allowed_here,
            );
        }
        value
    }

    fn check_big_int_suffix(&mut self) -> SyntaxKind {
        if self.byte_at(self.pos) == Some(b'n') {
            self.value_push_current('n');
            let radix = if self.token_flags.contains(TokenFlags::BINARY_SPECIFIER) {
                Some(2)
            } else if self.token_flags.contains(TokenFlags::OCTAL_SPECIFIER) {
                Some(8)
            } else {
                None
            };
            if let Some(radix) = radix {
                let value = self.numeric_token_value();
                let digits = radix_digits_to_decimal_string(&value[2..value.len() - 1], radix);
                self.value_set_prefixed(&digits, "n");
            }
            self.pos += 1;
            self.token = SyntaxKind::BigIntLiteral;
        } else {
            // tsc cooks non-bigint radix literals with
            // parseInt(digits, radix) — one correctly-rounded f64 —
            // then Number#toString ("" + numericValue); the
            // exact-decimal expansion above is the BigInt path's
            // cooking only. Long literals therefore round ONCE
            // through the exact decimal (a huge 0B… key names its
            // member "9.671406556917009e+24", not the full digits).
            let radix = if self.token_flags.contains(TokenFlags::BINARY_SPECIFIER) {
                Some(2)
            } else if self.token_flags.contains(TokenFlags::OCTAL_SPECIFIER) {
                Some(8)
            } else if self.token_flags.contains(TokenFlags::HEX_SPECIFIER) {
                Some(16)
            } else {
                None
            };
            let cooked = match radix {
                Some(radix) => Some(js_number_to_string(&radix_digits_to_decimal_string(
                    &self.numeric_token_value()[2..],
                    radix,
                ))),
                None if !is_canonical_js_integer_text(self.numeric_token_value()) => {
                    Some(js_number_to_string(self.numeric_token_value()))
                }
                None => None,
            };
            if let Some(cooked) = cooked {
                self.value_set(&cooked);
            }
            self.token = SyntaxKind::NumericLiteral;
        }
        self.token
    }

    fn check_for_identifier_start_after_numeric_literal(
        &mut self,
        numeric_start: usize,
        is_scientific: bool,
    ) {
        let Some(ch) = self.current_char() else {
            return;
        };
        if !chars::is_identifier_start(ch) {
            return;
        }

        let identifier_start = self.pos;
        let length = self.scan_identifier_part_length();
        if length == 1 && self.text[identifier_start..].starts_with('n') {
            let message = if is_scientific {
                &gen::A_bigint_literal_cannot_use_exponential_notation
            } else {
                &gen::A_bigint_literal_must_be_an_integer
            };
            self.error_at(numeric_start, identifier_start - numeric_start + 1, message);
        } else {
            self.error_at(
                identifier_start,
                length,
                &gen::An_identifier_or_keyword_cannot_immediately_follow_a_numeric_literal,
            );
            self.pos = identifier_start;
        }
    }

    #[cold]
    #[inline(never)]
    fn scan_identifier_part_length(&mut self) -> usize {
        // Measurement only: keep escape flags from leaking onto the token.
        let saved_token_flags = self.token_flags;
        let length = self.scan_identifier_part_length_worker();
        self.token_flags = saved_token_flags;
        length
    }

    #[cold]
    #[inline(never)]
    fn scan_identifier_part_length_worker(&mut self) -> usize {
        let start = self.pos;
        while let Some(ch) = self.current_char() {
            if chars::is_identifier_part(ch) {
                self.advance_char();
            } else if ch == '\\' {
                let escape_start = self.pos;
                if let Some((ch, _)) = self.scan_unicode_escape() {
                    if chars::is_identifier_part(ch) {
                        continue;
                    }
                }
                self.pos = escape_start;
                break;
            } else {
                break;
            }
        }
        self.pos - start
    }

    fn finish_token(&mut self, kind: SyntaxKind, width: usize) -> SyntaxKind {
        self.pos += width;
        self.token = kind;
        kind
    }

    /// tsgo's `<`, `=`, `>` and `|` cases (scanner/scanner.go:765-871): a
    /// merge conflict marker is reported and skipped as trivia.
    #[inline]
    fn skip_conflict_marker_trivia(&mut self) -> bool {
        let bytes = self.text.as_bytes();
        let byte = bytes[self.pos];
        // Ordinary operators cannot be seven repeated bytes. Reject them
        // before entering the cold conflict-marker scanner or its frame.
        if bytes.get(self.pos + 1) != Some(&byte) || bytes.get(self.pos + 6) != Some(&byte) {
            return false;
        }
        self.skip_conflict_marker_trivia_worker()
    }

    #[cold]
    #[inline(never)]
    fn skip_conflict_marker_trivia_worker(&mut self) -> bool {
        if !is_conflict_marker_trivia(self.text, self.pos) {
            return false;
        }
        self.report_conflict_marker();
        self.pos = scan_conflict_marker_trivia(self.text, self.pos);
        true
    }

    /// TS1185 at the marker. The marker is trivia, so the report leaves the
    /// tree complete.
    #[cold]
    #[inline(never)]
    fn report_conflict_marker(&mut self) {
        self.errors.push(ScanError {
            message: &gen::Merge_conflict_marker_encountered,
            start: self.pos,
            length: MERGE_CONFLICT_MARKER_LENGTH,
            args: Vec::new(),
            trivia_kind: Some(SyntaxKind::ConflictMarkerTrivia),
        });
    }

    #[cold]
    #[inline(never)]
    fn error_at(&mut self, start: usize, length: usize, message: &'static DiagnosticMessage) {
        self.error_at_with_args(start, length, message, Vec::new());
    }

    #[cold]
    #[inline(never)]
    fn error_at_with_args(
        &mut self,
        start: usize,
        length: usize,
        message: &'static DiagnosticMessage,
        args: Vec<String>,
    ) {
        self.errors.push(ScanError {
            message,
            start,
            length,
            args,
            trivia_kind: None,
        });
    }

    fn current_char(&self) -> Option<char> {
        if self.pos >= self.end {
            return None;
        }
        let byte = *self.text.as_bytes().get(self.pos)?;
        if byte < 0x80 {
            return Some(byte as char);
        }
        self.text.get(self.pos..self.end)?.chars().next()
    }

    fn advance_char(&mut self) {
        if self.pos < self.end
            && self
                .text
                .as_bytes()
                .get(self.pos)
                .is_some_and(|&byte| byte < 0x80)
        {
            self.pos += 1;
            return;
        }
        let ch = self
            .current_char()
            .expect("advance_char requires a current character");
        self.pos += ch.len_utf8();
    }

    /// Punctuation checks bound only the first byte by scanRange. Lookahead
    /// uses the full source, exactly like starts_with and tsgo charAt.
    #[inline]
    fn lookahead_byte(&self, offset: usize) -> Option<u8> {
        self.text.as_bytes().get(self.pos + offset).copied()
    }

    fn starts_with(&self, needle: &str) -> bool {
        self.pos.checked_add(needle.len()).is_some_and(|end| {
            // tsc's scanner first bounds the current code point with
            // `pos < end`, then uses codePointUnchecked/charCodeUnchecked
            // for punctuation and escape lookahead. A scanRange can
            // therefore recognize a multi-character token whose final
            // code unit lies just beyond the range boundary.
            end <= self.text.len()
                && self.text.as_bytes().get(self.pos..end) == Some(needle.as_bytes())
        })
    }

    fn byte_at(&self, pos: usize) -> Option<u8> {
        (pos < self.end)
            .then(|| self.text.as_bytes().get(pos).copied())
            .flatten()
    }
}

fn is_ascii_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

fn is_octal_digit(ch: char) -> bool {
    matches!(ch, '0'..='7')
}

/// Legacy emitter reconstruction for metadata with a UTF-8 cooked projection.
/// Parsed string/template nodes now own `JsString`; identity consumers read
/// those units directly and must not reconstruct their value through this API.
/// The remaining metadata migration is tracked as Stage 2 of the repair.
pub fn template_text_utf16(cooked: &str, raw: Option<&str>) -> Vec<u16> {
    raw.map(|raw| decode_raw_literal_utf16(raw, RawLiteralGrammar::Template))
        .filter(|units| cooked_agrees_with_units(cooked, units))
        .unwrap_or_else(|| cooked.encode_utf16().collect())
}

/// tsrs-native: the string-literal counterpart of [`template_text_utf16`].
/// `raw` is the token spelling between its quotes (`getTemplateLiteralRawText`
/// has no string analogue in tsc: `StringLiteral.text` is lossless there).
/// `scanString` applies `scanEscapeSequence(String | ReportErrors)` and never
/// normalizes an unescaped line terminator (it ends the token instead), so
/// the decode differs from the template grammar only there. The result is
/// the cooked text's own units unless the decode agrees with `cooked` at
/// every non-surrogate unit.
pub fn string_literal_text_utf16(cooked: &str, raw: &str) -> Vec<u16> {
    let units = decode_raw_literal_utf16(raw, RawLiteralGrammar::String);
    if cooked_agrees_with_units(cooked, &units) {
        units
    } else {
        cooked.encode_utf16().collect()
    }
}

/// Escape grammar of the literal whose stored raw spelling is decoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RawLiteralGrammar {
    /// `scanString`: an unescaped line terminator never occurs inside the
    /// stored spelling.
    String,
    /// `scanTemplateAndSetTokenValue`: an unescaped CR or CRLF cooks to LF.
    Template,
}

/// The legacy `String` projection mapped each unpaired surrogate to U+FFFD
/// before scanner-owned `JsString`; its old escape encoding mapped each
/// escape separately (two escapes forming a pair are two U+FFFD). Compare
/// with every surrogate unit and U+FFFD folded together: a decode that
/// differs anywhere else came from another escape mode (a tagged template's
/// verbatim invalid escape) or from a value-changing synthesis.
fn cooked_agrees_with_units(cooked: &str, units: &[u16]) -> bool {
    fn fold(unit: u16) -> u16 {
        if (0xD800..=0xDFFF).contains(&unit) {
            0xFFFD
        } else {
            unit
        }
    }
    units
        .iter()
        .copied()
        .map(fold)
        .eq(cooked.encode_utf16().map(fold))
}

/// tsrs-native: `scanEscapeSequence(EscapeSequenceScanningFlags.String |
/// ReportErrors)` (`_tsc.js:9066-9204`, `scan_escape_sequence` above)
/// replayed over a stored raw spelling, producing JavaScript UTF-16 code
/// units instead of a Rust `String`. Every report-mode value branch is
/// mirrored: `\0` before a digit and octal escapes cook to their code
/// (`scan_octal_escape`), `\8`/`\9` to the digit, malformed `\x`/`\u` and a
/// digitless, out-of-range or unterminated `\u{…}` to their raw slice
/// (`scan_extended_unicode_escape`), line continuations to nothing, a
/// backslash at the end to nothing, and every other escaped character to
/// itself. Diagnostics stay with the scanner; only the value is replayed.
fn decode_raw_literal_utf16(raw: &str, grammar: RawLiteralGrammar) -> Vec<u16> {
    let bytes = raw.as_bytes();
    let end = bytes.len();
    let mut units = Vec::with_capacity(end);
    let mut pos = 0usize;
    let char_at = |pos: usize| raw[pos..].chars().next();
    let is_octal_byte = |byte: &u8| matches!(byte, b'0'..=b'7');
    while pos < end {
        let ch = char_at(pos).expect("position is on a scalar boundary");
        if ch == '\r' && grammar == RawLiteralGrammar::Template {
            pos += 1;
            if bytes.get(pos) == Some(&b'\n') {
                pos += 1;
            }
            units.push(b'\n' as u16);
            continue;
        }
        if ch != '\\' {
            let mut encoded = [0u16; 2];
            units.extend_from_slice(ch.encode_utf16(&mut encoded));
            pos += ch.len_utf8();
            continue;
        }
        let start = pos;
        pos += 1;
        let Some(escaped) = char_at(pos) else {
            break;
        };
        pos += escaped.len_utf8();
        match escaped {
            '0' if !bytes.get(pos).is_some_and(u8::is_ascii_digit) => units.push(0),
            '0'..='7' => {
                if bytes.get(pos).is_some_and(is_octal_byte) {
                    pos += 1;
                }
                if matches!(escaped, '0'..='3') && bytes.get(pos).is_some_and(is_octal_byte) {
                    pos += 1;
                }
                let value = u32::from_str_radix(&raw[start + 1..pos], 8).unwrap_or(0xfffd);
                push_code_point_utf16(&mut units, value);
            }
            '8' | '9' => units.push(escaped as u16),
            'b' => units.push(0x0008),
            't' => units.push(b'\t' as u16),
            'n' => units.push(b'\n' as u16),
            'v' => units.push(0x000B),
            'f' => units.push(0x000C),
            'r' => units.push(b'\r' as u16),
            '\'' => units.push(b'\'' as u16),
            '"' => units.push(b'"' as u16),
            'u' if bytes.get(pos) == Some(&b'{') => {
                pos += 1;
                let digits_start = pos;
                while bytes.get(pos).is_some_and(u8::is_ascii_hexdigit) {
                    pos += 1;
                }
                let value = (pos > digits_start)
                    .then(|| u32::from_str_radix(&raw[digits_start..pos], 16).ok())
                    .flatten();
                let terminated = bytes.get(pos) == Some(&b'}');
                if terminated {
                    pos += 1;
                }
                match value {
                    Some(value) if value <= 0x10FFFF && terminated => {
                        push_code_point_utf16(&mut units, value);
                    }
                    _ => units.extend(raw[start..pos].encode_utf16()),
                }
            }
            'u' | 'x' => {
                let count = if escaped == 'u' { 4 } else { 2 };
                let digits_start = pos;
                let mut valid = true;
                for _ in 0..count {
                    if bytes.get(pos).is_some_and(u8::is_ascii_hexdigit) {
                        pos += 1;
                    } else {
                        valid = false;
                        break;
                    }
                }
                if valid {
                    let value = u32::from_str_radix(&raw[digits_start..pos], 16).unwrap_or(0xfffd);
                    push_code_point_utf16(&mut units, value);
                } else {
                    units.extend(raw[start..pos].encode_utf16());
                }
            }
            '\r' => {
                if bytes.get(pos) == Some(&b'\n') {
                    pos += 1;
                }
            }
            '\n' | '\u{2028}' | '\u{2029}' => {}
            other => {
                let mut encoded = [0u16; 2];
                units.extend_from_slice(other.encode_utf16(&mut encoded));
            }
        }
    }
    units
}

fn push_code_point_utf16(units: &mut Vec<u16>, value: u32) {
    if value <= 0xFFFF {
        units.push(value as u16);
    } else {
        let supplementary = value - 0x10000;
        units.push(0xD800 | (supplementary >> 10) as u16);
        units.push(0xDC00 | (supplementary & 0x03FF) as u16);
    }
}

fn trim_leading_zeroes(text: &str) -> &str {
    let trimmed = text.trim_start_matches('0');
    if trimmed.is_empty() {
        "0"
    } else {
        trimmed
    }
}

fn radix_digits_to_decimal_string(digits: &str, radix: u32) -> String {
    let mut decimal_digits = vec![0_u8];

    for byte in digits.bytes() {
        let Some(digit) = ascii_digit_value(byte) else {
            continue;
        };
        if digit >= radix {
            continue;
        }

        let mut carry = digit;
        for place in &mut decimal_digits {
            let value = u32::from(*place) * radix + carry;
            *place = (value % 10) as u8;
            carry = value / 10;
        }
        while carry > 0 {
            decimal_digits.push((carry % 10) as u8);
            carry /= 10;
        }
    }

    while decimal_digits.len() > 1 && decimal_digits.last() == Some(&0) {
        decimal_digits.pop();
    }

    decimal_digits
        .iter()
        .rev()
        .map(|digit| char::from(b'0' + *digit))
        .collect()
}

fn ascii_digit_value(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some(u32::from(byte - b'0')),
        b'a'..=b'f' => Some(u32::from(byte - b'a' + 10)),
        b'A'..=b'F' => Some(u32::from(byte - b'A' + 10)),
        _ => None,
    }
}

/// A decimal literal whose ECMA Number#toString is its own text: `0`, or up
/// to fifteen digits without a leading zero (every such value is below 2^53
/// and prints in positional form), so `"" + +text` is the identity.
fn is_canonical_js_integer_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    match bytes {
        [] => false,
        [b'0'] => true,
        [first, ..] => bytes.len() <= 15 && *first != b'0' && bytes.iter().all(u8::is_ascii_digit),
    }
}

fn js_number_to_string(text: &str) -> String {
    let normalized;
    let text = if text.starts_with('.') {
        normalized = format!("0{text}");
        normalized.as_str()
    } else {
        text
    };

    // tsc cooks numeric tokenValues as `"" + +text` — ECMA
    // Number#toString. Rust's f64 Display never switches to the
    // >= 1e21 exponent form (and expands small exponents), which
    // fabricated member names like "9671406556917009000000000" for
    // `9.671406556917009e+24:` keys — the canonical formatter in
    // tsc-rs-types is the ECMA algorithm.
    match text.parse::<f64>() {
        Ok(value) => tsc_types::js_number_to_string(value),
        Err(_) => "NaN".to_owned(),
    }
}

pub fn scan_tokens(text: &str, variant: LanguageVariant) -> Vec<TokenRecord> {
    let mut scanner = Scanner::new(text, variant);
    let offset_map = Utf16OffsetMap::new(text);
    let mut tokens = Vec::new();

    loop {
        let kind = scanner.scan();
        if kind == SyntaxKind::EndOfFileToken {
            break;
        }

        tokens.push(TokenRecord {
            kind,
            start: offset_map.byte_to_utf16(scanner.token_start()),
            end: offset_map.byte_to_utf16(scanner.pos()),
            preceding_line_break: scanner.has_preceding_line_break(),
        });
    }

    tokens
}

/// tsc getSpanOfTokenAtPosition: the byte span of the one token scanned at
/// the start of `text` (its start after the leading trivia, its end), with
/// the scanner's end-of-text position when nothing follows the trivia.
pub fn scan_first_token_span(text: &str, variant: LanguageVariant) -> (usize, usize) {
    let mut scanner = Scanner::new(text, variant);
    scanner.scan();
    (scanner.token_start(), scanner.pos())
}

/// The scanner's tsc TokenFlags on the literal token of `kind` that starts
/// at byte `start` of `text`, scanned as the parser scanned it: a template
/// middle or tail is rescanned from its `}`, a regular expression from its
/// `/`, and a JSX attribute value as tsc scanJsxAttributeValue scans it
/// (its backslashes are text). TypeScript 7.1 keeps these flags on its
/// literal nodes, where tsc keeps only some of them.
pub fn literal_token_flags(
    text: &str,
    start: usize,
    kind: SyntaxKind,
    jsx_attribute_value: bool,
) -> u32 {
    let mut scanner = Scanner::new(text, LanguageVariant::Standard);
    scanner.reset_token_state(start);
    match kind {
        SyntaxKind::StringLiteral if jsx_attribute_value => {
            scanner.scan_jsx_attribute_value();
        }
        SyntaxKind::TemplateMiddle | SyntaxKind::TemplateTail => {
            scanner.scan();
            scanner.re_scan_template_token(false);
        }
        SyntaxKind::RegularExpressionLiteral => {
            scanner.scan();
            scanner.re_scan_slash_token(false);
        }
        _ => {
            scanner.scan();
        }
    }
    scanner.token_flags.0
}

/// Scan source tokens lazily in UTF-8 byte space without materializing token
/// records or a UTF-16 offset map.
pub fn scan_byte_tokens(text: &str, variant: LanguageVariant) -> ByteTokenIter<'_> {
    ByteTokenIter {
        scanner: Scanner::new(text, variant),
        finished: false,
    }
}

/// Scan token kinds lazily, without materializing [`TokenRecord`] values or
/// the UTF-16 offset map used to populate their ranges.
///
/// Consumers which only need token classification can stop iteration at a
/// bounded prefix, avoiding work and memory proportional to the complete
/// source text.
pub fn scan_token_kinds(
    text: &str,
    variant: LanguageVariant,
) -> impl Iterator<Item = SyntaxKind> + '_ {
    let mut scanner = Scanner::new(text, variant);
    std::iter::from_fn(move || {
        let kind = scanner.scan();
        (kind != SyntaxKind::EndOfFileToken).then_some(kind)
    })
}

/// tsgo `GetScannerForSourceFile`: a scanner over a source file's text,
/// with the file's language version and variant, that has scanned the token
/// at `pos`. Token navigation (tsgo `astnav`) reads with it the tokens the
/// tree does not keep.
pub struct TokenScanner<'text> {
    scanner: Scanner<'text>,
}

impl<'text> TokenScanner<'text> {
    pub fn new(file: &'text crate::SourceFile, pos: usize) -> Self {
        let mut scanner = Scanner::new(file.text(), file.language_variant);
        scanner.reset_token_state(pos);
        scanner.scan();
        Self { scanner }
    }

    /// The scanner of tsgo's formatter (`newFormattingScanner`): over a
    /// source file's text with its language variant, with trivia as tokens
    /// and no token scanned yet at `pos`.
    pub fn with_trivia(file: &'text crate::SourceFile, pos: usize) -> Self {
        let mut scanner = Scanner::new(file.text(), file.language_variant);
        scanner.set_skip_trivia(false);
        scanner.reset_token_state(pos);
        Self { scanner }
    }

    pub fn token(&self) -> SyntaxKind {
        self.scanner.token()
    }

    pub fn token_full_start(&self) -> usize {
        self.scanner.full_start_pos()
    }

    pub fn token_start(&self) -> usize {
        self.scanner.token_start()
    }

    pub fn token_end(&self) -> usize {
        self.scanner.pos()
    }

    pub fn scan(&mut self) -> SyntaxKind {
        self.scanner.scan()
    }

    /// tsgo `ResetPos`: the token stays until the next scan.
    pub fn reset_pos(&mut self, pos: usize) {
        self.scanner.reset_pos(pos);
    }

    /// tsgo `ResetTokenState`.
    pub fn reset_token_state(&mut self, pos: usize) {
        self.scanner.reset_token_state(pos);
    }

    /// tsgo `ReScanJsxToken`.
    pub fn re_scan_jsx_token(&mut self, allow_multiline_jsx_text: bool) -> SyntaxKind {
        self.scanner.re_scan_jsx_token(allow_multiline_jsx_text)
    }

    /// tsgo `ReScanGreaterThanToken`: a `>` read again as `>>`, `>=` and
    /// the like.
    pub fn re_scan_greater_token(&mut self) -> SyntaxKind {
        self.scanner.re_scan_greater_token()
    }

    /// tsgo `ReScanSlashToken`: a `/` or `/=` read again as a regular
    /// expression.
    pub fn re_scan_slash_token(&mut self) -> SyntaxKind {
        self.scanner.re_scan_slash_token(false)
    }

    /// tsgo `ScanJsxIdentifier`: an identifier or keyword extended with the
    /// dashes a JSX name may have.
    pub fn scan_jsx_identifier(&mut self) -> SyntaxKind {
        self.scanner.scan_jsx_identifier()
    }

    /// tsgo `ReScanJsxAttributeValue`.
    pub fn re_scan_jsx_attribute_value(&mut self) -> SyntaxKind {
        self.scanner.re_scan_jsx_attribute_value()
    }

    /// tsgo `ReScanTemplateToken`: a `}` read again as a template middle
    /// or tail.
    pub fn re_scan_template_token(&mut self, is_tagged_template: bool) -> SyntaxKind {
        self.scanner.re_scan_template_token(is_tagged_template)
    }

    /// Whether the token is unterminated (tsgo `TokenFlagsUnterminated`).
    pub fn is_unterminated(&self) -> bool {
        self.scanner.is_unterminated()
    }
}

/// The scan half of tsc isValidBigIntString (18973-18989), which
/// probes `s + "n"` with a fresh scanner. The tsc probe scans with
/// skipTrivia:false so any trivia surfaces as a non-BigIntLiteral
/// result; this scanner skips trivia inside `scan()`, so the
/// start-adjacency checks below reject the same inputs. `None` means
/// the text is not exactly one optional minus + one BigIntLiteral
/// token covering the whole input, or the scan errored. The
/// round-trip comparison stays with the checker (parsePseudoBigInt
/// lives there).
pub struct BigIntStringScan {
    pub negative: bool,
    /// Scanner token value including the trailing `n`:
    /// radix-normalized for binary/octal (this scanner does at scan
    /// time what tsc defers to parsePseudoBigInt — checkBigIntSuffix
    /// converts exactly those two specifiers), raw for hex/decimal,
    /// separators stripped.
    pub token_value: String,
    /// tsc TokenFlags.ContainsSeparator — a validity gate upstream.
    pub contains_separator: bool,
}

pub fn scan_big_int_string(s: &str) -> Option<BigIntStringScan> {
    let text = format!("{s}n");
    let mut scanner = Scanner::new(&text, LanguageVariant::Standard);
    let mut token = scanner.scan();
    let mut expected_start = 0usize;
    let negative = token == SyntaxKind::MinusToken;
    if negative {
        if scanner.token_start() != 0 {
            return None;
        }
        expected_start = scanner.pos();
        token = scanner.scan();
    }
    if token != SyntaxKind::BigIntLiteral
        || scanner.token_start() != expected_start
        || scanner.pos() != text.len()
        || !scanner.errors().is_empty()
    {
        return None;
    }
    Some(BigIntStringScan {
        negative,
        token_value: scanner.numeric_token_value().to_owned(),
        contains_separator: scanner.token_flags.contains(TokenFlags::CONTAINS_SEPARATOR),
    })
}

/// tsc skipTrivia over the trivia forms this scanner produces (shebang,
/// whitespace, line breaks, single/multi-line comments).
pub fn skip_trivia(text: &str, start: usize) -> usize {
    skip_trivia_ex(text, start, SkipTriviaOptions::default())
}

/// tsgo `SkipTriviaOptions`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkipTriviaOptions {
    /// Stop after the first line break (`\r\n` is one).
    pub stop_after_line_break: bool,
    /// Stop at a comment instead of skipping it.
    pub stop_at_comments: bool,
    /// Inside a JSDoc comment: skip one `*` after each line break.
    pub in_js_doc: bool,
}

/// tsgo `IsIntrinsicJsxName`: a lowercase or dashed JSX tag name.
pub fn is_intrinsic_jsx_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_lowercase())
        || name.contains('-')
}

/// tsgo `GetShebang`: the text's `#!` line, without its line break.
pub fn get_shebang(text: &str) -> &str {
    if !text.starts_with("#!") {
        return "";
    }
    let end = text
        .find(['\n', '\r', '\u{2028}', '\u{2029}'])
        .unwrap_or(text.len());
    &text[..end]
}

/// tsgo `SkipTriviaEx` (scanner/scanner.go:2310-2397).
pub fn skip_trivia_ex(text: &str, start: usize, options: SkipTriviaOptions) -> usize {
    let mut pos = start;
    let mut can_consume_star = false;
    loop {
        if pos == 0 && text.starts_with("#!") {
            while let Some(ch) = text[pos..].chars().next() {
                if is_line_break(ch) {
                    break;
                }
                pos += ch.len_utf8();
            }
            continue;
        }
        let Some(ch) = text[pos..].chars().next() else {
            return pos;
        };
        if ch == '\r' || ch == '\n' {
            pos += 1;
            if ch == '\r' && text.as_bytes().get(pos) == Some(&b'\n') {
                pos += 1;
            }
            if options.stop_after_line_break {
                return pos;
            }
            can_consume_star = options.in_js_doc;
            continue;
        }
        if is_whitespace_like(ch) {
            pos += ch.len_utf8();
            continue;
        }
        if ch == '*' && can_consume_star {
            pos += 1;
            can_consume_star = false;
            continue;
        }
        if ch == '/' && options.stop_at_comments {
            return pos;
        }
        can_consume_star = false;
        if text[pos..].starts_with("//") {
            pos += 2;
            while let Some(ch) = text[pos..].chars().next() {
                if is_line_break(ch) {
                    break;
                }
                pos += ch.len_utf8();
            }
            continue;
        }
        if text[pos..].starts_with("/*") {
            pos += 2;
            loop {
                if text[pos..].starts_with("*/") {
                    pos += 2;
                    break;
                }
                let Some(ch) = text[pos..].chars().next() else {
                    return pos;
                };
                pos += ch.len_utf8();
            }
            continue;
        }
        if matches!(ch, '<' | '|' | '=' | '>') && is_conflict_marker_trivia(text, pos) {
            pos = scan_conflict_marker_trivia(text, pos);
            continue;
        }
        return pos;
    }
}

/// All conflict markers are one character repeated seven times
/// (tsgo mergeConflictMarkerLength, scanner/scanner.go:2402-2406).
const MERGE_CONFLICT_MARKER_LENGTH: usize = 7;

/// tsgo: isConflictMarkerTrivia (scanner/scanner.go:2408-2441). A `<<<<<<<`,
/// `|||||||` or `>>>>>>>` marker is followed by a space; `=======` by
/// anything. The marker starts a line.
pub(crate) fn is_conflict_marker_trivia(text: &str, pos: usize) -> bool {
    let bytes = text.as_bytes();
    if pos + 1 >= bytes.len() || bytes[pos + 1] != bytes[pos] {
        return false;
    }
    let mut at_line_start = pos == 0 || is_line_break(char::from(bytes[pos - 1]));
    if !at_line_start && pos >= 2 {
        // tsgo decodes the last rune of text[:pos-2]; a cut through a
        // character decodes as RuneError, which is no line break.
        at_line_start = text.is_char_boundary(pos - 2)
            && text[..pos - 2]
                .chars()
                .next_back()
                .is_some_and(is_line_break);
    }
    if !at_line_start || pos + MERGE_CONFLICT_MARKER_LENGTH >= bytes.len() {
        return false;
    }
    let ch = bytes[pos];
    if bytes[pos..pos + MERGE_CONFLICT_MARKER_LENGTH]
        .iter()
        .any(|byte| *byte != ch)
    {
        return false;
    }
    ch == b'=' || bytes[pos + MERGE_CONFLICT_MARKER_LENGTH] == b' '
}

/// tsgo: scanConflictMarkerTrivia (scanner/scanner.go:2443-2470). A `<` or
/// `>` marker runs to the end of its line; a `|` or `=` marker swallows
/// everything up to the next `=======` or `>>>>>>>` marker.
pub(crate) fn scan_conflict_marker_trivia(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    let ch = bytes[pos];
    if ch == b'<' || ch == b'>' {
        while let Some(next) = text[pos..].chars().next() {
            if is_line_break(next) {
                break;
            }
            pos += next.len_utf8();
        }
    } else {
        debug_assert!(ch == b'|' || ch == b'=');
        while pos < bytes.len() {
            let current = bytes[pos];
            if (current == b'=' || current == b'>')
                && current != ch
                && is_conflict_marker_trivia(text, pos)
            {
                break;
            }
            pos += 1;
        }
    }
    pos
}

/// tsc-port: isLineBreak @6.0.3
/// tsc-hash: 395982e80e116c8398678784061594649abf26264ad052748b2fa4af2a106ef9
/// tsc-span: _tsc.js:8337-8339
pub fn is_line_break(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// tsgo `stringutil.IsWhiteSpaceSingleLine`.
pub fn is_single_line_whitespace(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200B}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// tsc-port: isWhiteSpaceLike @6.0.3
/// tsc-hash: 124a9964c3f49bd1a6000a5b891b57fabe0f56a270a199ff89dc83ab089b0dad
/// tsc-span: _tsc.js:8331-8333
pub fn is_whitespace_like(ch: char) -> bool {
    is_line_break(ch) || is_single_line_whitespace(ch)
}

/// ECMAScript WhiteSpace ∪ LineTerminator — the set behind BOTH the
/// regex `\s` class and String.prototype.trim/trimStart, which the
/// comment-directive machinery uses (commentDirectiveRegEx*,
/// getDirectiveFromComment's trimStart, and the checker walk's
/// line.trim()). NOT the same set as tsc's isWhiteSpaceSingleLine:
/// U+0085 NEXT LINE and U+200B ZERO WIDTH SPACE are scanner
/// whitespace but NOT in `\s`, while U+FEFF is in both. Rust's
/// char::is_whitespace differs on both ends (has U+0085, lacks
/// U+FEFF), hence the explicit table.
pub fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// String.prototype.trimStart over the JS whitespace set.
pub fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_whitespace)
}

/// The two directive shapes (8202-8203):
/// `commentDirectiveRegExSingleLine = /^\/\/\/?\s*@(ts-expect-error|ts-ignore)/`
/// `commentDirectiveRegExMultiLine = /^(?:\/|\*)*\s*@(ts-expect-error|ts-ignore)/`
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CommentDirectiveRegEx {
    SingleLine,
    MultiLine,
}

/// tsc-port: getDirectiveFromComment @6.0.3
/// tsc-hash: 3f6a61f955474e2c6be73a5d5f5ec207f39b2517119ad3ab73c75ca7968249c0
/// tsc-span: _tsc.js:10858-10870
///
/// Expects the trimStart'd comment slice (the caller mirrors
/// appendIfCommentDirective's `text.trimStart()`). The regexes have no
/// word boundary after the directive name — `@ts-ignored` matches as
/// `@ts-ignore`, faithfully.
#[inline(never)]
fn get_directive_from_comment(
    text: &str,
    regex: CommentDirectiveRegEx,
) -> Option<CommentDirectiveKind> {
    let rest = match regex {
        // ^\/\/\/?  — two slashes, then at most one more.
        CommentDirectiveRegEx::SingleLine => {
            let rest = text.strip_prefix("//")?;
            rest.strip_prefix('/').unwrap_or(rest)
        }
        // ^(?:\/|\*)* — any contiguous run of slashes and asterisks.
        CommentDirectiveRegEx::MultiLine => text.trim_start_matches(['/', '*']),
    };
    let rest = js_trim_start(rest).strip_prefix('@')?;
    if rest.starts_with("ts-expect-error") {
        return Some(CommentDirectiveKind::ExpectError);
    }
    if rest.starts_with("ts-ignore") {
        return Some(CommentDirectiveKind::Ignore);
    }
    None
}

fn token_is_identifier_or_keyword(kind: SyntaxKind) -> bool {
    kind == SyntaxKind::Identifier
        || (kind as u16) >= (SyntaxKind::FirstKeyword as u16)
            && (kind as u16) <= (SyntaxKind::LastKeyword as u16)
}

#[cfg(test)]
#[path = "../tests/unit/scanner/tests.rs"]
mod tests;
