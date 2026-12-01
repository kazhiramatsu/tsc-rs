//! Pure TypeScript path operations on canonical JavaScript strings. These
//! operations preserve names; host path encoding is a separate boundary.
use tsc_diagnostics::{JsStr, JsString};

fn prefix(text: JsStr<'_>, end: usize) -> JsStr<'_> {
    text.split_at_byte(end)
        .expect("path grammar cuts whole code points")
        .0
}

fn suffix(text: JsStr<'_>, start: usize) -> JsStr<'_> {
    text.split_at_byte(start)
        .expect("path grammar cuts whole code points")
        .1
}

fn slice(text: JsStr<'_>, start: usize, end: usize) -> JsStr<'_> {
    prefix(suffix(text, start), end - start)
}

/// getEncodedRootLength/getRootLength, _tsc.js:5349–5390. Internally the
/// offset is in bytes: every root boundary is selected by ASCII punctuation
/// or the end of a canonical string. All subsequent slicing uses that unit.
fn root_end_byte(path: JsStr<'_>) -> usize {
    let bytes = path.as_bytes();
    let Some(&first) = bytes.first() else {
        return 0;
    };
    if matches!(first, b'/' | b'\\') {
        if bytes.get(1) != Some(&first) {
            return 1;
        }
        return bytes
            .iter()
            .enumerate()
            .skip(2)
            .find(|(_, byte)| **byte == first)
            .map_or(bytes.len(), |(index, _)| index + 1);
    }
    if first.is_ascii_alphabetic() && bytes.get(1) == Some(&b':') {
        if matches!(bytes.get(2), Some(b'/' | b'\\')) {
            return 3;
        }
        if bytes.len() == 2 {
            return 2;
        }
    }
    // tsgo: a dynamic file name (an untitled document's) roots at `^/`, an
    // encoded URI name past its scheme and authority.
    if first == b'^' && bytes.get(1) == Some(&b'/') {
        let prefix = tsc_host::DYNAMIC_URI_FILE_NAME_PREFIX.as_bytes();
        if let Some(rest) = bytes.strip_prefix(prefix) {
            if let Some(scheme_end) = rest.iter().position(|&byte| byte == b'/') {
                let authority_start = prefix.len() + scheme_end + 1;
                return match bytes[authority_start..]
                    .iter()
                    .position(|&byte| byte == b'/')
                {
                    Some(authority_end) => authority_start + authority_end + 1,
                    None => bytes.len(),
                };
            }
        }
        return 2;
    }
    let mut colons = memchr::memchr_iter(b':', bytes);
    let Some(scheme_end) = colons.find(|&index| bytes[index + 1..].starts_with(b"//")) else {
        return 0;
    };
    let authority_start = scheme_end + 3;
    let Some(length) = memchr::memchr(b'/', &bytes[authority_start..]) else {
        return bytes.len();
    };
    let authority_end = authority_start + length;
    if &bytes[..scheme_end] == b"file"
        && matches!(&bytes[authority_start..authority_end], b"" | b"localhost")
        && bytes
            .get(authority_end + 1)
            .is_some_and(u8::is_ascii_alphabetic)
    {
        let volume_start = authority_end + 2;
        let volume_end = match bytes.get(volume_start..) {
            Some([b':', ..]) => Some(volume_start + 1),
            Some([b'%', b'3', b'a' | b'A', ..]) => Some(volume_start + 3),
            _ => None,
        };
        if let Some(end) = volume_end {
            if bytes.get(end) == Some(&b'/') {
                return end + 1;
            }
            if end == bytes.len() {
                return end;
            }
        }
    }
    authority_end + 1
}

/// tsgo `canonicalDynamicURIPath`: an encoded dynamic name that is only
/// its root ends with a separator.
pub fn canonical_dynamic_uri_path(mut path: String) -> String {
    if tsc_host::is_encoded_dynamic_file_name(&path)
        && root_end_byte(JsStr::from_str(&path)) == path.len()
        && !path.ends_with('/')
    {
        path.push('/');
    }
    path
}

/// tspath `GetRootLength` as a split: the path's root (`/`, `c:/`, a UNC
/// or URL root) and the rest, or `None` for a relative path.
pub fn root_parts(path: JsStr<'_>) -> Option<(JsStr<'_>, JsStr<'_>)> {
    let end = root_end_byte(path);
    (end != 0).then(|| path.split_at_byte(end).expect("root boundary is canonical"))
}

/// TypeScript getBaseFileName without extension removal (_tsc.js:5398–5405).
/// The returned value is a JS string; a bare disk/UNC/URL root has no basename.
pub fn base_file_name<'p>(path: impl Into<JsStr<'p>>) -> JsString {
    let path = normalize_slashes(path.into());
    let path = path.as_js();
    if root_end_byte(path) == path.as_bytes().len() {
        return JsString::new();
    }
    let path = path.strip_suffix("/").unwrap_or(path);
    let after_separator = path
        .as_bytes()
        .iter()
        .rposition(|byte| *byte == b'/')
        .map_or(0, |index| index + 1);
    suffix(path, root_end_byte(path).max(after_separator)).to_owned()
}

/// `getDirectoryPath`: trim one trailing separator, then retain the prefix
/// through the last component boundary without truncating a disk/URL root.
pub fn directory_name(path: JsStr<'_>) -> JsString {
    crate::loader_counters::path("directory_name", path, None, false);
    // The loader asks per module request; an already-slashed path (every
    // canonical path) skips the normalizing copy.
    let normalized;
    let slashed = if path.as_bytes().contains(&b'\\') {
        normalized = normalize_slashes(path);
        normalized.as_js()
    } else {
        path
    };
    crate::loader_counters::js_owned("path.directory", slashed_directory_name(slashed))
}

/// The parent of a path with forward slashes is a prefix of that path.
pub(crate) fn slashed_directory_name(slashed: JsStr<'_>) -> JsStr<'_> {
    let root_length = root_end_byte(slashed);
    if root_length == slashed.as_bytes().len() {
        return slashed;
    }
    let trimmed = slashed.strip_suffix("/").unwrap_or(slashed);
    let last_separator = trimmed
        .as_bytes()
        .iter()
        .rposition(|byte| *byte == b'/')
        .unwrap_or(0);
    prefix(trimmed, root_length.max(last_separator))
}

fn replace_scalar(text: JsStr<'_>, separator: &str, replacement: &str) -> JsString {
    debug_assert!(!separator.is_empty());
    let mut rest = text;
    let mut result = crate::loader_counters::js_capacity("path.replace", text.as_bytes().len());
    while let Some((before, after)) = rest.split_once(separator) {
        result.push_js(before);
        result.push_str(replacement);
        rest = after;
    }
    result.push_js(rest);
    result
}

/// A pure path operation can retain its input until a changed spelling or
/// the public owned-returning boundary actually needs storage.
#[derive(Clone)]
pub(crate) enum PathText<'p> {
    Borrowed(JsStr<'p>),
    Owned(JsString),
}

impl<'p> PathText<'p> {
    pub(crate) fn slashed(path: JsStr<'p>) -> Self {
        crate::loader_counters::path("normalize_slashes", path, None, false);
        if path.as_bytes().contains(&b'\\') {
            Self::Owned(replace_scalar(path, "\\", "/"))
        } else {
            Self::Borrowed(path)
        }
    }

    pub(crate) fn as_js(&self) -> JsStr<'_> {
        match self {
            Self::Borrowed(path) => *path,
            Self::Owned(path) => path.as_js(),
        }
    }

    pub(crate) fn into_owned(self) -> JsString {
        match self {
            Self::Borrowed(path) => crate::loader_counters::js_owned("path.owned", path),
            Self::Owned(path) => path,
        }
    }
}

pub fn normalize_slashes(path: JsStr<'_>) -> JsString {
    PathText::slashed(path).into_owned()
}

/// The existing host's TypeScript filename case profile, applied to a JS
/// value before any filesystem conversion. Unpaired surrogates are unchanged
/// and break Unicode casing context; scalar runs use the shared profile.
pub(crate) fn file_name_lower_case(path: JsStr<'_>) -> JsString {
    tsc_host::to_file_name_lower_case_js(path)
}

pub(crate) fn file_name_key(path: JsStr<'_>, case_sensitive: bool) -> JsString {
    if case_sensitive {
        path.to_owned()
    } else {
        file_name_lower_case(path)
    }
}

/// `equateStringsCaseInsensitive` compares uppercase values. This differs
/// from the filename-key lowercase profile; unpaired units remain intact.
pub(crate) fn eq_ignore_case(left: JsStr<'_>, right: JsStr<'_>) -> bool {
    left == right || uppercase(left) == uppercase(right)
}

pub(crate) fn uppercase(value: JsStr<'_>) -> JsString {
    let mut result = JsString::new();
    for point in char::decode_utf16(value.code_units()) {
        match point {
            Ok(ch) => ch.to_uppercase().for_each(|ch| result.push(ch)),
            Err(unit) => result.push_code_unit(unit.unpaired_surrogate()),
        }
    }
    result
}

/// combinePaths, _tsc.js:5474–5487; root recognition precedes concatenation.
pub fn combine_paths(parent: JsStr<'_>, child: JsStr<'_>) -> JsString {
    let child = PathText::slashed(child);
    if parent.is_empty() || root_end_byte(child.as_js()) != 0 {
        return child.into_owned();
    }
    let mut combined = normalize_slashes(parent);
    if !child.as_js().is_empty() {
        if !combined.ends_with("/") {
            combined.push('/');
        }
        combined.push_js(child.as_js());
    }
    combined
}

fn has_relative_segment(path: JsStr<'_>) -> bool {
    // `/` is ASCII in WTF-8. A component is relative when it is `.` or `..`,
    // and a separator directly after a separator leaves an empty one: one
    // pass over the bytes sees every component's end, so dots inside an
    // ordinary file name never make it a relative segment. (The components
    // of a path are a few bytes each; a search for each next separator cost
    // more in its set-up than in its bytes, for every file name of a
    // program in every checker.)
    let bytes = path.as_bytes();
    let mut start = 0;
    for (index, &byte) in bytes.iter().enumerate() {
        if byte == b'/' {
            let segment = &bytes[start..index];
            if segment == b"." || segment == b".." || bytes.get(index + 1) == Some(&b'/') {
                return true;
            }
            start = index + 1;
        }
    }
    let segment = &bytes[start..];
    segment == b"." || segment == b".."
}

#[cfg(test)]
mod relative_segment_tests {
    use super::has_relative_segment;

    /// The form before the single pass: a search for each separator.
    fn by_separator_search(path: &[u8]) -> bool {
        let mut remaining = path;
        while let Some(end) = memchr::memchr(b'/', remaining) {
            let segment = &remaining[..end];
            if segment == b"." || segment == b".." || remaining.get(end + 1) == Some(&b'/') {
                return true;
            }
            remaining = &remaining[end + 1..];
        }
        remaining == b"." || remaining == b".."
    }

    /// Every string of up to seven characters over the alphabet that
    /// matters (a separator, a dot, a letter) answers as it did, and so do
    /// the shapes of real paths.
    #[test]
    fn the_single_pass_answers_as_the_search_for_each_separator_did() {
        let alphabet = *b"/.a";
        for length in 0..=7u32 {
            for code in 0..3usize.pow(length) {
                let mut text = Vec::with_capacity(length as usize);
                let mut rest = code;
                for _ in 0..length {
                    text.push(alphabet[rest % 3]);
                    rest /= 3;
                }
                let text = String::from_utf8(text).unwrap();
                assert_eq!(
                    has_relative_segment(text.as_str().into()),
                    by_separator_search(text.as_bytes()),
                    "{text:?}"
                );
            }
        }
        for (path, relative) in [
            ("/a/b/c.d.ts", false),
            ("/a/.b/..c/d..", false),
            (
                "/a/node_modules/.pnpm/x@1.0.0/node_modules/x/index.d.ts",
                false,
            ),
            ("c:/a/b.ts", false),
            ("", false),
            ("/", false),
            ("a", false),
            ("/a/./b", true),
            ("/a/../b", true),
            ("/a/b/.", true),
            ("/a/b/..", true),
            ("./a", true),
            ("../a", true),
            (".", true),
            ("..", true),
            ("//server/share", true),
            ("/a//b", true),
            ("/a/b//", true),
            ("/a/.../b", false),
        ] {
            assert_eq!(has_relative_segment(path.into()), relative, "{path:?}");
            assert_eq!(by_separator_search(path.as_bytes()), relative, "{path:?}");
        }
    }
}

fn simple_normalize(path: PathText<'_>) -> Result<PathText<'_>, PathText<'_>> {
    let text = path.as_js();
    crate::loader_counters::path("simple_normalize", text, None, false);
    if !has_relative_segment(text) {
        return Ok(path);
    }
    if !text.contains("/./") && !text.starts_with("./") {
        return Err(path);
    }
    let simplified = replace_scalar(text, "/./", "/");
    let simplified = simplified
        .as_js()
        .strip_prefix("./")
        .unwrap_or(simplified.as_js());
    if simplified != text && !has_relative_segment(simplified) {
        Ok(PathText::Owned(crate::loader_counters::js_owned(
            "path.simple",
            simplified,
        )))
    } else {
        Err(path)
    }
}

fn remove_trailing_separator_once(mut path: JsString, root_length: usize) -> JsString {
    if path.as_bytes().len() > root_length && path.ends_with("/") {
        assert!(path.truncate_bytes(path.as_bytes().len() - 1));
    }
    path
}

/// getNormalizedAbsolutePath, _tsc.js:5493–5567. Separator/dot searches are
/// byte operations at ASCII boundaries. The normalizedUpTo - 2 operation
/// below remains explicitly in UTF-16 units. Arbitrary segment values are
/// copied without scalar projection.
/// tspath `GetNormalizedAbsolutePath`.
pub fn normalized_absolute_path(path: JsStr<'_>, current_directory: JsStr<'_>) -> JsString {
    crate::loader_counters::path(
        "normalized_absolute_path",
        path,
        Some(current_directory),
        false,
    );
    let mut root_length = root_end_byte(path);
    let path = if root_length == 0 && !current_directory.is_empty() {
        let combined = combine_paths(current_directory, path);
        root_length = root_end_byte(combined.as_js());
        PathText::Owned(combined)
    } else {
        PathText::slashed(path)
    };
    normalized_absolute_path_worker(path, root_length)
}

/// The resolver already normalized separators while validating roots and
/// joining. Consume that exact spelling without a second slash pass.
pub(crate) fn normalized_slashed_absolute_path(path: PathText<'_>) -> JsString {
    crate::loader_counters::path(
        "normalized_absolute_path",
        path.as_js(),
        Some("".into()),
        false,
    );
    let root_length = root_end_byte(path.as_js());
    normalized_absolute_path_worker(path, root_length)
}

fn normalized_absolute_path_worker(path: PathText<'_>, root_length: usize) -> JsString {
    let path_text = match simple_normalize(path) {
        Ok(simple) => return remove_trailing_separator_once(simple.into_owned(), root_length),
        Err(path) => path,
    };
    let path = path_text.as_js();
    let root = prefix(path, root_length);
    let bytes = path.as_bytes();
    let mut normalized = None::<JsString>;
    let mut index = root_length;
    let mut normalized_up_to = index;
    let mut seen_non_dot_dot_segment = root_length != 0;
    while index < bytes.len() {
        let mut segment_start = index;
        while bytes[index] == b'/' && index + 1 < bytes.len() {
            index += 1;
        }
        if index > segment_start {
            normalized
                .get_or_insert_with(|| prefix(path, segment_start.saturating_sub(1)).to_owned());
            segment_start = index;
        }
        let mut segment_end = index + 1;
        while segment_end < bytes.len() && bytes[segment_end] != b'/' {
            segment_end += 1;
        }
        let segment = slice(path, segment_start, segment_end);
        if segment == "." {
            normalized.get_or_insert_with(|| prefix(path, normalized_up_to).to_owned());
        } else if segment == ".." {
            if !seen_non_dot_dot_segment {
                if let Some(normalized) = &mut normalized {
                    normalized.push_str(if normalized.as_bytes().len() == root_length {
                        ".."
                    } else {
                        "/.."
                    });
                } else {
                    normalized_up_to = index + 2;
                }
            } else if normalized.is_none() {
                // In an ASCII prefix, byte positions are UTF-16 positions.
                // Keep TypeScript's normalizedUpTo - 2 short-prefix rule and
                // exclude the final prefix byte from the backward slash scan.
                normalized = Some(if bytes[..normalized_up_to].is_ascii() {
                    let end = if normalized_up_to >= 2 {
                        bytes[..normalized_up_to - 1]
                            .iter()
                            .rposition(|&byte| byte == b'/')
                            .unwrap_or(0)
                            .max(root_length)
                    } else {
                        normalized_up_to
                    };
                    prefix(path, end).to_owned()
                } else {
                    let up_to_units = prefix(path, normalized_up_to).len_units();
                    if up_to_units >= 2 {
                        let end_units = path
                            .code_units()
                            .take(up_to_units - 1)
                            .enumerate()
                            .filter_map(|(index, unit)| (unit == u16::from(b'/')).then_some(index))
                            .last()
                            .unwrap_or(0)
                            .max(root.len_units());
                        path.substring(0, end_units)
                    } else {
                        prefix(path, normalized_up_to).to_owned()
                    }
                });
            } else if let Some(normalized) = &mut normalized {
                if let Some(last_slash) =
                    normalized.as_bytes().iter().rposition(|byte| *byte == b'/')
                {
                    assert!(normalized.truncate_bytes(last_slash.max(root_length)));
                } else {
                    *normalized = root.to_owned();
                }
                if normalized.as_bytes().len() == root_length {
                    seen_non_dot_dot_segment = root_length != 0;
                }
            }
        } else if let Some(normalized) = &mut normalized {
            if normalized.as_bytes().len() != root_length {
                normalized.push('/');
            }
            seen_non_dot_dot_segment = true;
            normalized.push_js(segment);
        } else {
            seen_non_dot_dot_segment = true;
            normalized_up_to = segment_end;
        }
        index = segment_end + 1;
    }
    normalized
        .unwrap_or_else(|| remove_trailing_separator_once(path_text.into_owned(), root_length))
}

pub(crate) fn normalized_config_dir_value_path<'b>(
    value: JsStr<'_>,
    config_base_path: impl Into<JsStr<'b>>,
) -> Option<JsString> {
    let config_base_path = config_base_path.into();
    crate::loader_counters::path(
        "normalized_config_dir_value_path",
        value,
        Some(config_base_path),
        false,
    );
    if !starts_with_ignore_case(value, CONFIG_DIR_TEMPLATE) {
        return None;
    }
    // TypeScript's admission is case insensitive, but replace is case
    // sensitive. Preserve that distinction (including the dotless-i case).
    let substituted = if let Some((before, after)) = value.split_once(CONFIG_DIR_TEMPLATE) {
        let mut result = before.to_owned();
        result.push_str("./");
        result.push_js(after);
        result
    } else {
        value.to_owned()
    };
    Some(normalized_absolute_path(
        substituted.as_js(),
        config_base_path,
    ))
}

pub(crate) fn normalized_config_value_path<'b>(
    value: JsStr<'_>,
    base_path: impl Into<JsStr<'b>>,
) -> JsString {
    let base_path = base_path.into();
    crate::loader_counters::path(
        "normalized_config_value_path",
        value,
        Some(base_path),
        false,
    );
    normalized_absolute_path(if value.is_empty() { ".".into() } else { value }, base_path)
}

const CONFIG_DIR_TEMPLATE: &str = "${configDir}";

pub(crate) fn starts_with_config_dir_template<'s>(value: impl Into<JsStr<'s>>) -> bool {
    starts_with_ignore_case(value, CONFIG_DIR_TEMPLATE)
}

/// TypeScript's ignore-case startsWith uppercases a UTF-16 slice instead of
/// applying ASCII-only folding. Keep the allocation-free common ASCII path,
/// then reproduce that Unicode behavior for spellings such as dotless-i.
///
/// tsc-port: equateStringsCaseInsensitive @6.0.3
/// tsc-hash: ab81c5a8cd044f72148e7e8ecb60f7003c0c3afb2b7ecde10d6bc4f48132975a
/// tsc-span: _tsc.js:905-906
/// tsc-port: startsWith @6.0.3
/// tsc-hash: b0a4b4a17f81742d08ed6267db9860c810ceb118696b1c83bd7655f9fa1b10b4
/// tsc-span: _tsc.js:1078-1079
fn starts_with_ignore_case<'s>(value: impl Into<JsStr<'s>>, prefix: &str) -> bool {
    let value = value.into();
    if let Some(candidate) = value.as_bytes().get(..prefix.len()) {
        if candidate.eq_ignore_ascii_case(prefix.as_bytes()) {
            return true;
        }
        if candidate.is_ascii() {
            return false;
        }
    }
    let prefix_length = prefix.encode_utf16().count();
    let candidate = value.substring(0, prefix_length);
    // A surrogate cannot case-fold to the scalar config-dir marker. Other
    // Unicode scalars retain the existing JavaScript uppercase comparison.
    candidate
        .as_str()
        .is_some_and(|candidate| candidate.to_uppercase() == prefix.to_uppercase())
}

#[cfg(test)]
#[path = "../tests/unit/js_path/tests.rs"]
mod tests;

/// TypeScript normalizePath (_tsc.js:5568-5576), including relative names
/// and the caller's trailing directory separator. No host or case folding.
pub fn normalize_path(path: JsStr<'_>) -> JsString {
    crate::loader_counters::path("normalize_path", path, None, false);
    let path = match simple_normalize(PathText::slashed(path)) {
        Ok(simple) => return simple.into_owned(),
        Err(path) => path,
    };
    let trailing = path.as_js().ends_with("/");
    let root_length = root_end_byte(path.as_js());
    let mut normalized = normalized_absolute_path_worker(path, root_length);
    if !normalized.is_empty() && trailing && !normalized.ends_with("/") {
        normalized.push('/');
    }
    normalized
}

#[test]
fn relative_api_names_match_typescript_normalize_path() {
    // Observed with the pinned TypeScript 6.0.3 normalizePath, including
    // its final-dotdot behavior; do not substitute host path semantics.
    for (input, expected) in [
        ("./", ""),
        ("a/../", "a/"),
        ("a/./", "a/"),
        ("a//", "a/"),
        ("../", "../"),
        ("a/..", "a"),
        ("./src/a.tsx", "src/a.tsx"),
        ("src/deep/../a.tsx", "src/a.tsx"),
    ] {
        assert_eq!(
            normalize_path(input.into()),
            JsString::from(expected),
            "{input}"
        );
    }
}

/// tsgo-port: tspath.GetPathComponents and reducePathComponents @7.1
/// (path.go:134-147, 287-315): the root (empty for a relative path) followed
/// by the non-empty, non-`.` segments, with `..` folding the preceding
/// segment.
fn reduced_path_components(path: JsStr<'_>) -> Vec<JsStr<'_>> {
    let (root, rest) = path
        .split_at_byte(root_end_byte(path))
        .expect("root boundary is canonical");
    let mut reduced = vec![root];
    for component in rest.split_ascii(b'/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            if reduced.len() > 1 {
                if reduced[reduced.len() - 1] != ".." {
                    reduced.pop();
                    continue;
                }
            } else if !reduced[0].is_empty() {
                continue;
            }
        }
        reduced.push(component);
    }
    reduced
}

/// tsgo-port: tspath.GetPathFromPathComponents @7.1 (path.go:270-281)
fn path_from_components(components: &[JsStr<'_>]) -> JsString {
    let Some((root, rest)) = components.split_first() else {
        return JsString::new();
    };
    let mut path = JsString::new();
    if !root.is_empty() {
        path.push_js(*root);
        if !path.ends_with("/") {
            path.push('/');
        }
    }
    for (index, component) in rest.iter().enumerate() {
        if index != 0 {
            path.push('/');
        }
        path.push_js(*component);
    }
    path
}

/// The path of `to` relative to the directory `from_directory`, both
/// absolute. The roots compare case-insensitively and the remaining
/// components follow the host's file-name case sensitivity; paths with
/// different roots keep `to` as it is.
///
/// tsgo-port: tspath.GetRelativePathFromDirectory and
/// GetPathComponentsRelativeTo @7.1 (path.go:765-815)
pub(crate) fn relative_path_from_directory(
    from_directory: JsStr<'_>,
    to: JsStr<'_>,
    use_case_sensitive_file_names: bool,
) -> JsString {
    let from = reduced_path_components(from_directory);
    let to = reduced_path_components(to);
    let mut start = 0;
    while start < from.len().min(to.len()) {
        let equal = if start == 0 || !use_case_sensitive_file_names {
            eq_ignore_case(from[start], to[start])
        } else {
            from[start] == to[start]
        };
        if !equal {
            break;
        }
        start += 1;
    }
    if start == 0 {
        return path_from_components(&to);
    }
    let mut components = vec![JsStr::from("")];
    components.extend(std::iter::repeat_n(JsStr::from(".."), from.len() - start));
    components.extend_from_slice(&to[start..]);
    path_from_components(&components)
}

#[test]
fn relative_path_from_directory_matches_tsgo() {
    for (from, to, case_sensitive, expected) in [
        ("/b", "/b", true, ""),
        ("/b", "/", true, ".."),
        ("/b", "/b/deep", true, "deep"),
        ("/a/b", "/a/c/d", true, "../c/d"),
        ("/a/B", "/a/b/c", true, "../b/c"),
        ("/a/B", "/a/b/c", false, "c"),
        ("c:/a", "c:/b", true, "../b"),
        ("C:/a", "c:/b", true, "../b"),
        ("c:/a", "d:/b", true, "d:/b"),
    ] {
        assert_eq!(
            relative_path_from_directory(from.into(), to.into(), case_sensitive),
            expected,
            "{from} -> {to} (case sensitive: {case_sensitive})"
        );
    }
}

/// tsgo `tspath.extensionsToRemove`: the extensions a file name's output
/// spelling drops, declaration extensions first.
pub const EXTENSIONS_TO_REMOVE: [&str; 12] = [
    ".d.ts", ".d.mts", ".d.cts", ".mjs", ".mts", ".cjs", ".cts", ".ts", ".js", ".tsx", ".jsx",
    ".json",
];

/// tsgo `FileExtensionIs`: a path longer than the extension ending in it.
pub fn file_extension_is<'p>(path: impl Into<JsStr<'p>>, extension: &str) -> bool {
    let path = path.into();
    if extension.is_ascii() {
        // An ASCII extension (every one tsgo tests) is a code unit a byte, so
        // a path ending in it holds more code units exactly when it holds
        // more bytes: no walk over the path's code units.
        return path.as_bytes().len() > extension.len() && path.ends_with(extension);
    }
    path.len_units() > extension.encode_utf16().count() && path.ends_with(extension)
}

/// tsgo `TryGetExtensionFromPath`: the removable extension of a path.
pub fn extension_from_path<'p>(path: impl Into<JsStr<'p>>) -> Option<&'static str> {
    let path = path.into();
    EXTENSIONS_TO_REMOVE
        .iter()
        .copied()
        .find(|extension| file_extension_is(path, extension))
}

/// tsgo `RemoveFileExtension`.
pub fn remove_file_extension<'p>(path: impl Into<JsStr<'p>>) -> JsString {
    let path = path.into();
    extension_from_path(path)
        .and_then(|extension| path.strip_suffix(extension))
        .unwrap_or(path)
        .to_owned()
}

/// The final component of a path (after its last `/` or `\\`).
fn base_name_of(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// tsgo `GetAnyExtensionFromPath` without an extension list: the final
/// component's suffix from its last dot.
pub fn any_extension(path: &str) -> &str {
    let base = base_name_of(path);
    base.rfind('.').map_or("", |index| &base[index..])
}

/// tsgo `HasExtension`: any dot in the final path component.
pub fn has_extension(path: &str) -> bool {
    base_name_of(path).contains('.')
}

/// tsgo `IsDeclarationFileName`: `.d.ts`, `.d.mts`, `.d.cts`, or a
/// `.d.<extension>.ts` file.
pub fn is_declaration_file_name(path: &str) -> bool {
    !declaration_file_extension(path).is_empty()
}

/// tsgo `GetDeclarationFileExtension`: a file name's declaration extension
/// (`.d.json.ts` among them), if any.
pub fn declaration_file_extension(path: &str) -> &str {
    let base = base_name_of(path);
    for extension in [".d.ts", ".d.cts", ".d.mts"] {
        if base.ends_with(extension) {
            return extension;
        }
    }
    if base.ends_with(".ts") {
        if let Some(index) = base.find(".d.") {
            return &base[index..];
        }
    }
    ""
}

/// tsgo `ChangeAnyExtension` without an extension list: the path with its
/// final extension replaced (a leading dot added when missing); a path
/// without one unchanged.
pub fn change_any_extension(path: &str, extension: &str) -> String {
    let current = any_extension(path);
    if current.is_empty() {
        return path.to_owned();
    }
    let stem = &path[..path.len() - current.len()];
    if extension.starts_with('.') {
        format!("{stem}{extension}")
    } else {
        format!("{stem}.{extension}")
    }
}

/// tsgo `ChangeFullExtension`: a path with its whole extension replaced —
/// a declaration extension from its `.d` (`.d.css.ts` among them), else
/// as [`change_extension`] replaces it.
pub fn change_full_extension<'p>(path: impl Into<JsStr<'p>>, extension: &str) -> JsString {
    let path = path.into();
    let declaration = declaration_file_extension(&path.to_string_lossy()).to_owned();
    if declaration.is_empty() {
        return change_extension(path, extension);
    }
    replace_extension(path, &declaration, extension)
}

/// tsgo `ChangeExtension`: a path with the first of
/// [`EXTENSIONS_TO_REMOVE`] it ends with replaced (a leading dot added when
/// missing); a path with none unchanged.
pub fn change_extension<'p>(path: impl Into<JsStr<'p>>, extension: &str) -> JsString {
    let path = path.into();
    match EXTENSIONS_TO_REMOVE
        .iter()
        .find(|current| path.ends_with(current))
    {
        Some(current) => replace_extension(path, current, extension),
        None => path.to_owned(),
    }
}

/// `path` without its extension `current`, with `extension` after it.
fn replace_extension(path: JsStr<'_>, current: &str, extension: &str) -> JsString {
    let mut result = path
        .strip_suffix(current)
        .expect("the extension ends the path")
        .to_owned();
    if !extension.is_empty() && !extension.starts_with('.') {
        result.push_str(".");
    }
    result.push_str(extension);
    result
}

/// tsgo `module.TryGetJSExtensionForFile`: the JavaScript extension of a
/// file's output.
pub fn try_get_js_extension_for_file<'p>(
    file_name: impl Into<JsStr<'p>>,
    options: &tsc_types::CompilerOptions,
) -> Option<&'static str> {
    match extension_from_path(file_name)? {
        ".ts" | ".d.ts" => Some(".js"),
        ".tsx" => Some(if options.jsx == Some(1) {
            ".jsx"
        } else {
            ".js"
        }),
        ".js" => Some(".js"),
        ".jsx" => Some(".jsx"),
        ".json" => Some(".json"),
        ".d.mts" | ".mts" | ".mjs" => Some(".mjs"),
        ".d.cts" | ".cts" | ".cjs" => Some(".cjs"),
        _ => None,
    }
}

#[cfg(test)]
#[path = "../tests/unit/js_path/legacy.rs"]
mod legacy;
