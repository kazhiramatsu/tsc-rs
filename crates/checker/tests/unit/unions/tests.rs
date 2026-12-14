use tsc_binder::bind_source_file;
use tsc_syntax::{parse_published_source_file, ParseOptions, ScriptKind};
use tsc_types::{CompilerOptions, TypeData, TypeFlags, UnionReduction};

use crate::relpin::find_probe_annotation;
use crate::relpin::{probe_relation, RelpinQuery, RelpinRelation, RelpinVerdict};
use crate::state::CheckerState;

fn with_state<R>(text: &str, run: impl FnOnce(&mut CheckerState) -> R) -> R {
    let options = CompilerOptions::default();
    let mut source = parse_published_source_file(
        "unions-test.ts".to_owned(),
        text.to_owned(),
        ParseOptions {
            script_kind: ScriptKind::Ts,
            ..ParseOptions::default()
        },
        None,
    );
    assert!(source.parse_diagnostics.is_empty());
    let binder = bind_source_file(&mut source);
    let mut state = CheckerState::new(binder.source, &binder, &options);
    run(&mut state)
}

fn annotation(state: &mut CheckerState, name: &str) -> tsc_types::TypeId {
    let node = find_probe_annotation(state.binder.source(0), name).expect("annotation");
    state.get_type_from_type_node(node).expect("resolves")
}

#[test]
fn subtype_reduction_drops_strict_subtypes() {
    with_state(
        "declare var a: { a: number, b: string };\ndeclare var b: { a: number };\n",
        |state| {
            let literal_a = state.tables.get_string_literal_type("a");
            let string = state.tables.intrinsics.string;
            // "a" is a strict subtype of string: Subtype reduction
            // collapses to string (Literal reduction already does
            // via removeRedundantLiteralTypes — exercise the
            // object case for removeSubtypes proper).
            assert_eq!(
                state
                    .get_union_type_ex(&[literal_a, string], UnionReduction::Subtype)
                    .expect("reduces"),
                string
            );
            let wide = annotation(state, "a");
            let narrow = annotation(state, "b");
            // { a, b } is a strict subtype of { a }: the union
            // subtype-reduces to { a } alone.
            assert_eq!(
                state
                    .get_union_type_ex(&[wide, narrow], UnionReduction::Subtype)
                    .expect("reduces"),
                narrow
            );
            // Literal reduction keeps both members.
            let unreduced = state
                .get_union_type_ex(&[wide, narrow], UnionReduction::Literal)
                .expect("constructs");
            assert!(state
                .tables
                .flags_of(unreduced)
                .intersects(TypeFlags::UNION));
            // reduceVoidUndefined: undefined folds into void under
            // Subtype reduction only.
            let void = state.tables.intrinsics.void;
            let undefined = state.tables.intrinsics.undefined;
            assert_eq!(
                state
                    .get_union_type_ex(&[void, undefined], UnionReduction::Subtype)
                    .expect("reduces"),
                void
            );
            let kept = state
                .get_union_type_ex(&[void, undefined], UnionReduction::Literal)
                .expect("constructs");
            assert!(state.tables.flags_of(kept).intersects(TypeFlags::UNION));
        },
    );
}

#[test]
fn eager_array_roots_precede_user_types_in_union_order() {
    with_state(
        "interface Array<T> { readonly length: number; [index: number]: T; }\n\
         type Record<K extends keyof any, T> = { [P in K]: T };\n\
         declare var record: Record<string, any>;\n",
        |state| {
            // Public program runs complete this initializeTypeChecker block
            // before the first source check. Drive the same boundary directly
            // in this state-level ordering regression.
            state.materialize_init_global_diagnostics();
            let any_array = state.any_array_type().expect("any array root");
            let record = annotation(state, "record");
            let union = state
                .get_union_type_ex(&[record, any_array], UnionReduction::Literal)
                .expect("constructs");
            let TypeData::Union { types, .. } = &state.tables.type_of(union).data else {
                panic!("distinct object types form a union");
            };
            assert_eq!(state.tables.list(*types), &[any_array, record]);
            assert_eq!(
                state.type_to_string(union).expect("union renders"),
                "any[] | Record<string, any>"
            );
        },
    );
}

#[test]
fn checker_side_unions_reduce_template_matched_string_literals() {
    with_state("declare var t: `a${string}`;\n", |state| {
        let template = annotation(state, "t");
        let abc = state.tables.get_string_literal_type("abc");
        let xyz = state.tables.get_string_literal_type("xyz");
        // "abc" matches `a${string}` and is absorbed; "xyz" does
        // not and survives.
        assert_eq!(
            state
                .get_union_type_ex(&[abc, template], UnionReduction::Literal)
                .expect("reduces"),
            template
        );
        let mixed = state
            .get_union_type_ex(&[xyz, template], UnionReduction::Literal)
            .expect("constructs");
        let TypeData::Union { types, .. } = &state.tables.type_of(mixed).data else {
            panic!("unmatched literal survives the union");
        };
        assert_eq!(state.tables.list(*types).len(), 2);
    });
}

#[test]
fn intersections_extract_redundant_template_literals() {
    // Matching literal absorbs the template; a pattern template
    // with a non-matching literal collapses to never.
    assert!(matches!(
        probe_relation(&RelpinQuery {
            setup: "",
            source: "\"abc\" & `a${string}`",
            target: "\"abc\"",
            source_is_fresh: false,
            relation: RelpinRelation::Assignable,
            options: &CompilerOptions::default(),
        }),
        RelpinVerdict::Related
    ));
    assert!(matches!(
        probe_relation(&RelpinQuery {
            setup: "",
            source: "\"xyz\" & `a${string}`",
            target: "never",
            source_is_fresh: false,
            relation: RelpinRelation::Assignable,
            options: &CompilerOptions::default(),
        }),
        RelpinVerdict::Related
    ));
}

#[test]
fn common_supertype_prefers_single_supertypes_over_unions() {
    with_state("declare var u: string | null;\n", |state| {
        let a = state.tables.get_string_literal_type("a");
        let b = state.tables.get_string_literal_type("b");
        let string = state.tables.intrinsics.string;
        // Same-base literals join as a union.
        let union = state.get_common_supertype(&[a, b]).expect("join");
        assert!(state.tables.flags_of(union).intersects(TypeFlags::UNION));
        // A strict supertype in the set wins.
        assert_eq!(
            state.get_common_supertype(&[a, string]).expect("join"),
            string
        );
        // Nullable members re-add their nullability after the join
        // (strictNullChecks default-on).
        let string_or_null = annotation(state, "u");
        let joined = state
            .get_common_supertype(&[string_or_null, a])
            .expect("join");
        let TypeData::Union { types, .. } = &state.tables.type_of(joined).data else {
            panic!("nullable join is a union");
        };
        assert!(state
            .tables
            .list(*types)
            .contains(&state.tables.intrinsics.null));
        assert!(state.tables.list(*types).contains(&string));
    });
}

#[test]
fn subtype_key_reuse_keeps_discriminants_with_different_names_separate() {
    with_state(
        "declare let a: { kind: 'a'; payload: number };\ndeclare let b: { kind: 'a' };\ndeclare let c: { kind: 'b'; payload: number };\ndeclare let d: { kind: 'b' };\ndeclare let e: { tag: 'e'; payload: number };\ndeclare let f: { tag: 'e' };\ndeclare let g: { other: 'g' };\n",
        |state| {
            let mut types: Vec<_> = ["a", "b", "c", "d", "e", "f", "g"].into_iter()
                .map(|name| annotation(state, name)).collect();
            let expected = vec![types[1], types[3], types[5], types[6]];
            assert!(state.remove_subtypes(&mut types, true).unwrap());
            assert_eq!(types, expected);
        },
    );
}

#[test]
fn template_union_end_guard_keeps_tsgo_ascii_and_surrogate_diagnostics() {
    // Pinned tsgo aa8149273, fixtures/D2.ts, --strict --target esnext --noEmit.
    // Each union includes both matching ends and a rejected prefix/suffix.
    let text = r#"type Folded = "pre-x-end" | "pre--end" | "wrong" | "pre-x-bad" | `pre-${string}-end`;
declare let folded: Folded;
const observe: never = folded;
declare let mismatch: "wrong";
const rejected: `pre-${string}-end` = mismatch;
type Unicode = "\uD800ok\uDC00" | "\uD800bad" | "\uFFFDok\uDC00" | `\uD800${string}\uDC00`;
declare let unicode: Unicode;
const observeUnicode: never = unicode;
type Emoji = "😀ok終" | "😀bad" | `😀${string}終`;
declare let emoji: Emoji;
const observeEmoji: never = emoji;
"#;
    let options = tsc_types::CompilerOptions {
        strict: Some(true),
        target: Some(tsc_types::ScriptTarget::ES_NEXT.bits()),
        ..tsc_types::CompilerOptions::default()
    };
    crate::state::test_support::with_program_state(&[("a.ts", text)], &options, |state| {
        state.check_source_file(0);
        let messages = state
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code() == 2322)
            .map(|diagnostic| {
                tsc_diagnostics::render::flattened_message(&diagnostic.message, "\n", None)
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            [
                r#"Type 'Folded' is not assignable to type 'never'.
  Type '"pre-x-bad"' is not assignable to type 'never'."#,
                r#"Type '"wrong"' is not assignable to type '`pre-${string}-end`'."#,
                r#"Type 'Unicode' is not assignable to type 'never'.
  Type '"\uD800bad"' is not assignable to type 'never'."#,
                r#"Type 'Emoji' is not assignable to type 'never'.
  Type '"😀bad"' is not assignable to type 'never'."#,
            ]
        );
    });
}

#[test]
fn template_groups_preserve_utf16_prefixes_and_overlapping_patterns() {
    // Pinned tsgo aa8149273 accepts the three matched literals below and
    // reports TS2322 for "abz-a", "", and "x" against this pattern union.
    let text = r#"declare let integer: `ab${number}-a`;
declare let other: `ab${string}-b`;
declare let emoji: `x😀${string}!`;
declare let short: `x${string}!`;
"#;
    with_state(text, |state| {
        let integer = annotation(state, "integer");
        let other = annotation(state, "other");
        let emoji = annotation(state, "emoji");
        let short = annotation(state, "short");
        let groups = state
            .template_prefix_groups(&[integer, other, emoji])
            .unwrap();
        assert_eq!(groups[&[97, 98]], [integer, other]);
        assert_eq!(groups[&[120, 0xd83d]], [emoji]);
        assert!(state.template_prefix_groups(&[integer, short]).is_none());

        let mut patterns = vec![integer, other, emoji];
        let mut keep = vec![];
        for i in 0..16 {
            patterns.push(state.tables.get_template_literal_type(
                &[format!("p{i}"), String::new()],
                &[state.tables.intrinsics.string],
            ));
            keep.push(
                state
                    .tables
                    .get_string_literal_type(format!("q{i}").as_str()),
            );
        }
        let mut types = patterns.clone();
        for value in ["x😀!", "ab3-a", "ab4-b"] {
            types.push(state.tables.get_string_literal_type(value));
        }
        for value in ["abz-a", "", "x"] {
            keep.push(state.tables.get_string_literal_type(value));
        }
        types.extend_from_slice(&keep);
        state
            .remove_string_literals_matched_by_template_literals(&mut types)
            .unwrap();
        patterns.extend_from_slice(&keep);
        assert_eq!(types, patterns);
    });
}
