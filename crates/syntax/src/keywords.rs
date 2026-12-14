// tsgo textToKeyword over the bytes of an identifier.
use crate::SyntaxKind;

const KEYWORDS: &[(&str, SyntaxKind)] = &[
    ("abstract", SyntaxKind::AbstractKeyword),
    ("accessor", SyntaxKind::AccessorKeyword),
    ("any", SyntaxKind::AnyKeyword),
    ("as", SyntaxKind::AsKeyword),
    ("assert", SyntaxKind::AssertKeyword),
    ("asserts", SyntaxKind::AssertsKeyword),
    ("async", SyntaxKind::AsyncKeyword),
    ("await", SyntaxKind::AwaitKeyword),
    ("bigint", SyntaxKind::BigIntKeyword),
    ("boolean", SyntaxKind::BooleanKeyword),
    ("break", SyntaxKind::BreakKeyword),
    ("case", SyntaxKind::CaseKeyword),
    ("catch", SyntaxKind::CatchKeyword),
    ("class", SyntaxKind::ClassKeyword),
    ("const", SyntaxKind::ConstKeyword),
    ("constructor", SyntaxKind::ConstructorKeyword),
    ("continue", SyntaxKind::ContinueKeyword),
    ("debugger", SyntaxKind::DebuggerKeyword),
    ("declare", SyntaxKind::DeclareKeyword),
    ("default", SyntaxKind::DefaultKeyword),
    ("defer", SyntaxKind::DeferKeyword),
    ("delete", SyntaxKind::DeleteKeyword),
    ("do", SyntaxKind::DoKeyword),
    ("else", SyntaxKind::ElseKeyword),
    ("enum", SyntaxKind::EnumKeyword),
    ("export", SyntaxKind::ExportKeyword),
    ("extends", SyntaxKind::ExtendsKeyword),
    ("false", SyntaxKind::FalseKeyword),
    ("finally", SyntaxKind::FinallyKeyword),
    ("for", SyntaxKind::ForKeyword),
    ("from", SyntaxKind::FromKeyword),
    ("function", SyntaxKind::FunctionKeyword),
    ("get", SyntaxKind::GetKeyword),
    ("global", SyntaxKind::GlobalKeyword),
    ("if", SyntaxKind::IfKeyword),
    ("implements", SyntaxKind::ImplementsKeyword),
    ("import", SyntaxKind::ImportKeyword),
    ("in", SyntaxKind::InKeyword),
    ("infer", SyntaxKind::InferKeyword),
    ("instanceof", SyntaxKind::InstanceOfKeyword),
    ("interface", SyntaxKind::InterfaceKeyword),
    ("intrinsic", SyntaxKind::IntrinsicKeyword),
    ("is", SyntaxKind::IsKeyword),
    ("keyof", SyntaxKind::KeyOfKeyword),
    ("let", SyntaxKind::LetKeyword),
    ("module", SyntaxKind::ModuleKeyword),
    ("namespace", SyntaxKind::NamespaceKeyword),
    ("never", SyntaxKind::NeverKeyword),
    ("new", SyntaxKind::NewKeyword),
    ("null", SyntaxKind::NullKeyword),
    ("number", SyntaxKind::NumberKeyword),
    ("object", SyntaxKind::ObjectKeyword),
    ("of", SyntaxKind::OfKeyword),
    ("out", SyntaxKind::OutKeyword),
    ("override", SyntaxKind::OverrideKeyword),
    ("package", SyntaxKind::PackageKeyword),
    ("private", SyntaxKind::PrivateKeyword),
    ("protected", SyntaxKind::ProtectedKeyword),
    ("public", SyntaxKind::PublicKeyword),
    ("readonly", SyntaxKind::ReadonlyKeyword),
    ("require", SyntaxKind::RequireKeyword),
    ("return", SyntaxKind::ReturnKeyword),
    ("satisfies", SyntaxKind::SatisfiesKeyword),
    ("set", SyntaxKind::SetKeyword),
    ("source", SyntaxKind::SourceKeyword),
    ("static", SyntaxKind::StaticKeyword),
    ("string", SyntaxKind::StringKeyword),
    ("super", SyntaxKind::SuperKeyword),
    ("switch", SyntaxKind::SwitchKeyword),
    ("symbol", SyntaxKind::SymbolKeyword),
    ("this", SyntaxKind::ThisKeyword),
    ("throw", SyntaxKind::ThrowKeyword),
    ("true", SyntaxKind::TrueKeyword),
    ("try", SyntaxKind::TryKeyword),
    ("type", SyntaxKind::TypeKeyword),
    ("typeof", SyntaxKind::TypeOfKeyword),
    ("undefined", SyntaxKind::UndefinedKeyword),
    ("unique", SyntaxKind::UniqueKeyword),
    ("unknown", SyntaxKind::UnknownKeyword),
    ("using", SyntaxKind::UsingKeyword),
    ("var", SyntaxKind::VarKeyword),
    ("void", SyntaxKind::VoidKeyword),
    ("while", SyntaxKind::WhileKeyword),
    ("with", SyntaxKind::WithKeyword),
    ("yield", SyntaxKind::YieldKeyword),
];

#[derive(Clone, Copy)]
struct Keyword {
    head: u64,
    tail: u32,
    kind: SyntaxKind,
    len: u8,
}

// The first eight bytes in little-endian order, shifted up for shorter
// words. The multiplier was found by testing this keyword set for
// collisions. A match compares the length and all bytes, including the
// last four bytes of a long word.
const fn keyword_slot(head: u64) -> usize {
    (head.wrapping_mul(0x7131_db4d_ec8e_276d) >> 56) as usize
}

const fn short_head(bytes: &[u8]) -> u64 {
    let mut head = 0;
    let mut i = 0;
    while i < bytes.len() {
        head = (head >> 8) | ((bytes[i] as u64) << 56);
        i += 1;
    }
    head
}

const fn tail(bytes: &[u8], len: usize) -> u32 {
    u32::from_le_bytes([
        bytes[len - 4],
        bytes[len - 3],
        bytes[len - 2],
        bytes[len - 1],
    ])
}

const KEYWORD_SLOTS: [Keyword; 256] = {
    let mut slots = [Keyword {
        head: 0,
        tail: 0,
        kind: SyntaxKind::Unknown,
        len: 0,
    }; 256];
    let mut index = 0;
    while index < KEYWORDS.len() {
        let (word, kind) = KEYWORDS[index];
        let bytes = word.as_bytes();
        let len = bytes.len();
        assert!(len >= 2 && len <= 11);
        let head = match bytes.first_chunk::<8>() {
            Some(&first) => u64::from_le_bytes(first),
            None => short_head(bytes),
        };
        let slot = keyword_slot(head);
        assert!(slots[slot].len == 0, "keyword hash collision");
        slots[slot] = Keyword {
            head,
            tail: if len > 8 { tail(bytes, len) } else { 0 },
            kind,
            len: len as u8,
        };
        index += 1;
    }
    slots
};

#[inline]
pub(crate) fn keyword_kind(text: &str) -> Option<SyntaxKind> {
    keyword_prefix(text.as_bytes(), text.len())
}

/// Match the first `len` bytes of `source`. The scanner can supply the
/// remaining source, so even short identifiers normally take one load.
/// The shift discards any bytes following the identifier.
#[inline(always)]
pub(crate) fn keyword_prefix(source: &[u8], len: usize) -> Option<SyntaxKind> {
    debug_assert!(len <= source.len());
    if !(2..=11).contains(&len) {
        return None;
    }
    let head = match source.first_chunk::<8>() {
        Some(&first) => u64::from_le_bytes(first) << (8usize.saturating_sub(len) * 8),
        None => short_head(&source[..len]),
    };
    let entry = KEYWORD_SLOTS[keyword_slot(head)];
    // Test the head and length together. The tail needs a separate
    // check only for a possible match longer than eight bytes.
    if (entry.head != head) | (entry.len as usize != len) {
        return None;
    }
    if len > 8 && tail(source, len) != entry.tail {
        return None;
    }
    Some(entry.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_recognition_ignores_bytes_after_the_token() {
        for &(word, kind) in KEYWORDS {
            for trailing in [0, b'a', b'_', 0xff] {
                let mut text = word.as_bytes().to_vec();
                text.extend([trailing; 10]);
                assert_eq!(keyword_prefix(&text, word.len()), Some(kind));
                for i in 0..word.len() {
                    let old = text[i];
                    for byte in 0..=u8::MAX {
                        text[i] = byte;
                        let expected = KEYWORDS
                            .iter()
                            .find(|(word2, _)| word2.as_bytes() == &text[..word.len()])
                            .map(|&(_, kind)| kind);
                        assert_eq!(keyword_prefix(&text, word.len()), expected);
                    }
                    text[i] = old;
                }
            }
        }
    }

    #[test]
    fn every_keyword_and_near_miss() {
        // Literal expected numeric kinds retain the original mapping independently
        // of the lookup table and its hash construction.
        let expected: &[(&str, u16)] = &[
            ("abstract", 128),
            ("accessor", 129),
            ("any", 133),
            ("as", 130),
            ("assert", 132),
            ("asserts", 131),
            ("async", 134),
            ("await", 135),
            ("bigint", 163),
            ("boolean", 136),
            ("break", 83),
            ("case", 84),
            ("catch", 85),
            ("class", 86),
            ("const", 87),
            ("constructor", 137),
            ("continue", 88),
            ("debugger", 89),
            ("declare", 138),
            ("default", 90),
            ("defer", 166),
            ("delete", 91),
            ("do", 92),
            ("else", 93),
            ("enum", 94),
            ("export", 95),
            ("extends", 96),
            ("false", 97),
            ("finally", 98),
            ("for", 99),
            ("from", 161),
            ("function", 100),
            ("get", 139),
            ("global", 162),
            ("if", 101),
            ("implements", 119),
            ("import", 102),
            ("in", 103),
            ("infer", 140),
            ("instanceof", 104),
            ("interface", 120),
            ("intrinsic", 141),
            ("is", 142),
            ("keyof", 143),
            ("let", 121),
            ("module", 144),
            ("namespace", 145),
            ("never", 146),
            ("new", 105),
            ("null", 106),
            ("number", 150),
            ("object", 151),
            ("of", 165),
            ("out", 147),
            ("override", 164),
            ("package", 122),
            ("private", 123),
            ("protected", 124),
            ("public", 125),
            ("readonly", 148),
            ("require", 149),
            ("return", 107),
            ("satisfies", 152),
            ("set", 153),
            ("source", 167),
            ("static", 126),
            ("string", 154),
            ("super", 108),
            ("switch", 109),
            ("symbol", 155),
            ("this", 110),
            ("throw", 111),
            ("true", 112),
            ("try", 113),
            ("type", 156),
            ("typeof", 114),
            ("undefined", 157),
            ("unique", 158),
            ("unknown", 159),
            ("using", 160),
            ("var", 115),
            ("void", 116),
            ("while", 117),
            ("with", 118),
            ("yield", 127),
        ];
        for &(word, kind) in expected {
            assert_eq!(keyword_kind(word).map(|k| k as u16), Some(kind), "{word}");
            assert_eq!(keyword_kind(&word.to_uppercase()), None);
            let mut mutation = word.as_bytes().to_vec();
            for position in 0..mutation.len() {
                let original = mutation[position];
                for byte in 0..=127u8 {
                    mutation[position] = byte;
                    let expected_kind = expected.iter().find_map(|&(name, kind)| {
                        (name.as_bytes() == mutation.as_slice()).then_some(kind)
                    });
                    let text = std::str::from_utf8(&mutation).expect("ASCII mutation");
                    assert_eq!(
                        keyword_kind(text).map(|kind| kind as u16),
                        expected_kind,
                        "{text:?}"
                    );
                }
                mutation[position] = original;
            }

            for suffix in ["_", "0", "\0", "é"] {
                assert_eq!(keyword_kind(&format!("{word}{suffix}")), None);
                assert_eq!(keyword_kind(&format!("{suffix}{word}")), None);
            }
        }
        for word in [
            "",
            "a",
            "i",
            "ofx",
            "typeofx",
            "constructo",
            "constructorx",
            "😀",
            "éé",
        ] {
            assert_eq!(keyword_kind(word), None, "{word:?}");
        }
    }
}
