use super::*;

#[test]
fn module_basenames_match_typescript_values_and_root_boundaries() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../fixtures/utf16-generated-module-names.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        assert_eq!(
            base_file_name(value(&case["value_utf16"]).as_js()),
            value(&case["expected"]["base_name_utf16"]),
            "{}",
            case["case_id"]
        );
    }
}

#[test]
fn file_option_value_phases_match_repeated_typescript_config_observations() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../fixtures/utf16-config-path-values.json")).unwrap();
    assert_eq!(fixture["repetitions"], 2);
    for case in fixture["cases"].as_array().unwrap() {
        let input = value(&case["value_utf16"]);
        let base = case["base"].as_str().unwrap();
        let written = normalize_slashes(input.as_js());
        let converted = if starts_with_config_dir_template(&written) {
            written
        } else {
            normalized_config_value_path(written.as_js(), base)
        };
        let finalized =
            normalized_config_dir_value_path(converted.as_js(), base).unwrap_or(converted);
        assert_eq!(
            finalized,
            value(&case["out_dir_utf16"]),
            "{}",
            case["case_id"]
        );
    }
}
fn value(units: &serde_json::Value) -> JsString {
    JsString::from_code_units(
        &units
            .as_array()
            .unwrap()
            .iter()
            .map(|unit| unit.as_u64().unwrap() as u16)
            .collect::<Vec<_>>(),
    )
}
#[test]
fn lexical_paths_match_repeated_typescript_values() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../fixtures/utf16-lexical-paths.json")).unwrap();
    assert_eq!(fixture["repetitions"], 2);
    for case in fixture["cases"].as_array().unwrap() {
        let path = value(&case["path_utf16"]);
        let base = value(&case["base_utf16"]);
        let root_length = prefix(path.as_js(), root_end_byte(path.as_js())).len_units();
        assert_eq!(
            root_length,
            case["root_length"].as_u64().unwrap() as usize,
            "root {}",
            case["case_id"]
        );
        assert_eq!(
            normalized_absolute_path(path.as_js(), base.as_js()),
            value(&case["normalized_utf16"]),
            "normalize {}",
            case["case_id"]
        );
        assert_eq!(
            combine_paths(base.as_js(), path.as_js()),
            value(&case["combined_utf16"]),
            "combine {}",
            case["case_id"]
        );
    }
}

#[test]
fn relative_segments_are_found_between_separators() {
    for (path, expected) in [
        ("a/b", false),
        ("/", false),
        ("a/", false),
        ("//", true),
        ("a//", true),
        ("a/..", true),
        ("http://host/path", true),
        ("./a", true),
        ("a/../b", true),
        ("a/.", true),
        ("..", true),
        (".", true),
        ("a//b", true),
        ("a/.b/c", false),
        ("a/b./c", false),
        ("a/.../b", false),
        ("/a/b", false),
        ("", false),
        ("é/./x", true),
        ("é/x", false),
    ] {
        assert_eq!(
            has_relative_segment(JsString::from(path).as_js()),
            expected,
            "{path}"
        );
    }
}

/// tsgo `tspath.ChangeFullExtension`: a declaration extension goes from its
/// `.d` (an arbitrary `.d.css.ts` among them), else a removable extension;
/// a path with neither stays as it is.
#[test]
fn change_full_extension_matches_tsgo() {
    for (path, extension, expected) in [
        ("/a/file.d.ts", ".js", "/a/file.js"),
        ("/a/file.d.mts", ".mjs", "/a/file.mjs"),
        ("/a/app.d.css.ts", ".css", "/a/app.css"),
        ("/a/data.d.json.ts", ".json", "/a/data.json"),
        ("/a/file.ts", ".js", "/a/file.js"),
        ("/a/file.ts", "js", "/a/file.js"),
        ("/a/file.d.ts", "", "/a/file"),
        ("/a/dist/**/*", ".*", "/a/dist/**/*"),
        ("/a/file.css", ".js", "/a/file.css"),
    ] {
        assert_eq!(
            change_full_extension(JsStr::from_str(path), extension).to_string_lossy(),
            expected,
            "{path} {extension}"
        );
    }
}

/// tsgo `tspath.ChangeExtension`: the first removable extension a path ends
/// with (a declaration file's `.d.ts`, but only `.ts` of `.d.css.ts`); a
/// path with none stays as it is.
#[test]
fn change_extension_matches_tsgo() {
    for (path, extension, expected) in [
        ("/a/file.d.ts", ".js", "/a/file.js"),
        ("/a/app.d.css.ts", ".js", "/a/app.d.css.js"),
        ("/a/file.mts", ".mjs", "/a/file.mjs"),
        ("/a/file.css", ".js", "/a/file.css"),
    ] {
        assert_eq!(
            change_extension(JsStr::from_str(path), extension).to_string_lossy(),
            expected,
            "{path} {extension}"
        );
    }
}

#[test]
fn file_extension_is_counts_code_units_for_ascii_extensions_by_bytes() {
    // tsgo FileExtensionIs: len(path) > len(extension) && HasSuffix; the byte
    // test of an ASCII extension must answer as the code-unit count does.
    let lone =
        JsString::from_code_units(&[0xd800, u16::from(b'.'), u16::from(b't'), u16::from(b's')]);
    let cases: [(JsString, &str); 10] = [
        (JsString::from("a.ts"), ".ts"),
        (JsString::from(".ts"), ".ts"),
        (JsString::from("é.ts"), ".ts"),
        (JsString::from("😀.d.ts"), ".d.ts"),
        (JsString::from(".d.ts"), ".d.ts"),
        (JsString::from("a.d.ts"), ".ts"),
        (JsString::from("a.tsx"), ".ts"),
        (JsString::from(""), ".ts"),
        (lone, ".ts"),
        (JsString::from("éé"), "é"),
    ];
    for (path, extension) in cases {
        let by_units = path.as_js().len_units() > extension.encode_utf16().count()
            && path.as_js().ends_with(extension);
        assert_eq!(
            file_extension_is(path.as_js(), extension),
            by_units,
            "{path:?} {extension:?}"
        );
    }
    assert!(file_extension_is(JsString::from("é.ts").as_js(), ".ts"));
    assert!(!file_extension_is(JsString::from(".ts").as_js(), ".ts"));
}
