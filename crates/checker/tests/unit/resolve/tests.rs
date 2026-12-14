use tsc_diagnostics::DiagnosticCategory;
use tsc_syntax::{NodeData, NodeId, SyntaxKind};
use tsc_types::{CompilerOptions, SymbolFlags, TypeFlags};

use crate::state::test_support::with_program_state;
use crate::state::CheckerState;
use crate::{check_program, check_program_with_libs, InputFile};

#[test]
fn canonical_name_resolution_keeps_lone_surrogates_distinct() {
    use tsc_types::{EscapedName, JsString};

    with_program_state(
        &[("a.ts", "export {};")],
        &CompilerOptions::default(),
        |state| {
            let names = [[0xd800], [0xd801], [0xdc00], [0xfffd]]
                .map(|units| JsString::from_code_units(&units));
            let symbols = names
                .iter()
                .map(|name| {
                    let escaped = EscapedName::escape(name.as_js());
                    let symbol = state.binder.create_symbol(SymbolFlags::TYPE_ALIAS, escaped);
                    std::sync::Arc::make_mut(&mut state.globals).insert(escaped, symbol);
                    symbol
                })
                .collect::<Vec<_>>();
            for (name, symbol) in names.iter().zip(symbols) {
                assert_eq!(
                    state.resolve_name(None, name.as_js(), SymbolFlags::TYPE, None, false, false),
                    Ok(Some(symbol))
                );
                assert_eq!(
                    state.resolve_name(None, name.as_js(), SymbolFlags::TYPE, None, false, true),
                    Ok(None)
                );
            }
        },
    );
}

/// First Identifier node whose text is `text`, in allocation order.
fn identifier_named(state: &CheckerState, text: &str) -> NodeId {
    let source = state.binder.source(0);
    source
        .arena
        .node_ids()
        .find(|&id| {
            matches!(
                source.arena.node(id).data(),
                NodeData::Identifier(data) if data.escaped_text == text
            )
        })
        .expect("identifier present")
}

fn annotation_of_var(state: &CheckerState, name: &str) -> NodeId {
    crate::relpin::find_probe_annotation(state.binder.source(0), name)
        .expect("declared var with annotation")
}

#[test]
fn qualified_name_resolves_through_namespace_exports() {
    with_program_state(
        &[(
            "a.ts",
            "namespace N { export interface I { a: number } }\ndeclare var v: N.I;\n",
        )],
        &CompilerOptions::default(),
        |state| {
            let annotation = annotation_of_var(state, "v");
            let resolved = state
                .get_type_from_type_node(annotation)
                .expect("qualified interface reference resolves");
            assert!(state
                .tables
                .flags_of(resolved)
                .intersects(TypeFlags::OBJECT));
            let symbol = state
                .tables
                .type_of(resolved)
                .symbol
                .expect("interface symbol");
            assert_eq!(state.binder.symbol(symbol).escaped_name, "I");
            assert!(state.diagnostics.is_empty(), "{:?}", state.diagnostics);
        },
    );
}

#[test]
fn a_block_shadows_only_its_local_uses_and_preserves_deferred_reads() {
    // tsgo aa8149273 --strict --noEmit --target esnext.
    let text = r#"const count = "outer";
function g() {
    {
        const before: number = count;
        const capture = () => count;
        const count = 1;
        const bad: string = capture();
    }
    const text: string = count;
}
"#;
    let options = CompilerOptions {
        strict: Some(true),
        ..CompilerOptions::default()
    };
    with_program_state(&[("a.ts", text)], &options, |state| {
        state.check_source_file(0);
        let rows: Vec<_> = state
            .diagnostics
            .iter()
            .filter(|d| d.file_name.is_some() && d.category() == DiagnosticCategory::Error)
            .map(|d| (d.code(), d.start.unwrap(), d.length.unwrap()))
            .collect();
        let count = text.find("count;").unwrap() as u32;
        assert_eq!(
            rows,
            [
                (2448, count, 5),
                (2454, count, 5),
                (2322, text.find("bad").unwrap() as u32, 3)
            ]
        );
    });
}

#[test]
fn inner_scope_shadows_outer() {
    with_program_state(
        &[(
            "a.ts",
            "interface I { a: number }\nfunction f() { interface I { b: string } var v: I; }\n",
        )],
        &CompilerOptions::default(),
        |state| {
            // Resolve "I" from the annotation inside f: the inner
            // interface wins.
            let annotation = annotation_of_var(state, "v");
            let symbol = state
                .resolve_name(Some(annotation), "I", SymbolFlags::TYPE, None, false, false)
                .expect("resolve_name")
                .expect("inner interface resolves");
            let declaration = state.binder.symbol(symbol).declarations()[0];
            let outer = state
                .resolve_name(
                    Some(state.binder.source(0).root),
                    "I",
                    SymbolFlags::TYPE,
                    None,
                    false,
                    false,
                )
                .expect("resolve_name")
                .expect("outer interface resolves");
            assert_ne!(symbol, outer);
            // The inner declaration sits inside f's body.
            assert!(state
                .find_ancestor_of_kind(declaration, SyntaxKind::FunctionDeclaration)
                .is_some());
        },
    );
}

#[test]
fn repeated_local_probes_still_filter_meaning_and_respect_shadowing() {
    with_program_state(
        &[("a.ts", "export const Item = 1; function f() { interface Item { x: number } var v: Item; return Item; }")],
        &CompilerOptions::default(),
        |state| {
            let annotation = annotation_of_var(state, "v");
            let mut resolve = |name: &str, meaning| {
                state.resolve_name(Some(annotation), name, meaning, None, false, false).unwrap()
            };
            let interface = resolve("Item", SymbolFlags::TYPE).unwrap();
            let value = resolve("Item", SymbolFlags::VALUE).unwrap();
            assert_ne!(interface, value);
            for _ in 0..2 {
                assert_eq!(resolve("Item", SymbolFlags::VALUE), Some(value));
                assert_eq!(resolve("Item", SymbolFlags::TYPE), Some(interface));
                assert_eq!(resolve("Missing", SymbolFlags::VALUE), None);
                assert_eq!(resolve("Missing", SymbolFlags::TYPE), None);
            }
        },
    );
}

#[test]
fn arguments_resolves_inside_functions_only() {
    with_program_state(
        &[(
            "a.ts",
            "function f() { var n: number; }\nvar outer: string;\n",
        )],
        &CompilerOptions::default(),
        |state| {
            let inner = identifier_named(state, "n");
            let resolved = state
                .resolve_name(
                    Some(inner),
                    "arguments",
                    SymbolFlags::VARIABLE,
                    None,
                    false,
                    false,
                )
                .expect("resolve_name")
                .expect("arguments resolves inside f");
            assert_eq!(resolved, state.arguments_symbol);
            let outer = identifier_named(state, "outer");
            assert_eq!(
                state
                    .resolve_name(
                        Some(outer),
                        "arguments",
                        SymbolFlags::VARIABLE,
                        None,
                        false,
                        false,
                    )
                    .expect("resolve_name"),
                None
            );
        },
    );
}

#[test]
fn class_type_parameter_resolves_in_members() {
    with_program_state(
        &[("a.ts", "class C<T> { m(v: T): void {} }\n")],
        &CompilerOptions::default(),
        |state| {
            // From the parameter annotation inside m, T resolves to
            // the class's type parameter through the class-members
            // arm.
            let v = identifier_named(state, "v");
            let symbol = state
                .resolve_name(
                    Some(v),
                    "T",
                    SymbolFlags::TYPE_PARAMETER,
                    None,
                    false,
                    false,
                )
                .expect("resolve_name")
                .expect("class type parameter resolves");
            assert_eq!(
                state.kind_of(state.binder.symbol(symbol).declarations()[0]),
                SyntaxKind::TypeParameter
            );
        },
    );
}

#[test]
fn const_resolution_inside_const_assertion_returns_none() {
    for text in ["var v = 1 as const;\n", "var v = <const>1;\n"] {
        with_program_state(&[("a.ts", text)], &CompilerOptions::default(), |state| {
            let constant = tsc_types::EscapedName::internal("const");
            let symbol = state
                .binder
                .create_symbol(SymbolFlags::TYPE_ALIAS, constant);
            std::sync::Arc::make_mut(&mut state.globals).insert(constant, symbol);
            let root = state.binder.source(0).root;
            let inner = identifier_named(state, "const");
            for (node, expected) in [(inner, None), (root, Some(symbol))] {
                assert_eq!(
                    state.resolve_name(Some(node), constant, SymbolFlags::TYPE, None, false, false),
                    Ok(expected)
                );
            }
        });
    }
}

#[test]
fn blocks_without_locals_walk_through_to_the_next_declaration() {
    // tsgo aa8149273 --strict --noEmit --target esnext. The first read
    // crosses a block with no locals. The last sees the outer binding.
    let text = r#"const value = 1;
function test(flag: boolean): 1 {
    if (flag) {
        if (flag) { return value; }
        const value = 2;
        return value;
    }
    return value;
}
"#;
    let options = CompilerOptions {
        strict: Some(true),
        ..CompilerOptions::default()
    };
    with_program_state(&[("a.ts", text)], &options, |state| {
        state.check_source_file(0);
        let mut rows: Vec<_> = state
            .diagnostics
            .iter()
            .filter(|d| d.file_name.is_some() && d.category() == DiagnosticCategory::Error)
            .map(|d| (d.start.unwrap(), d.code()))
            .collect();
        rows.sort_unstable();
        let mut returns = text.match_indices("return").map(|(i, _)| i as u32);
        let first = returns.next().unwrap();
        let second = returns.next().unwrap();
        assert_eq!(
            rows,
            [
                (first, 2322),
                (first + 7, 2448),
                (first + 7, 2454),
                (second, 2322)
            ]
        );
    });
}

#[test]
fn deferred_context_uses_the_type_query_and_the_published_function_syntax() {
    with_program_state(
        &[("a.ts", "declare let x: number; type Q = typeof x; (() => x)(); (async () => x)(); const f = function () { return x; };\n")],
        &CompilerOptions::default(),
        |state| {
            let source = state.binder.source(0);
            let mut contexts = source.arena.node_ids().filter(|&node| {
                matches!(source.arena.node(node).kind, SyntaxKind::TypeQuery | SyntaxKind::ArrowFunction | SyntaxKind::FunctionExpression)
            });
            let query = contexts.next().unwrap();
            let sync = contexts.next().unwrap();
            let asynchronous = contexts.next().unwrap();
            let deferred = contexts.next().unwrap();
            assert!(contexts.next().is_none());
            assert!(state.get_is_deferred_context(query, state.kind_of(query), None));
            assert!(!state.get_is_deferred_context(sync, state.kind_of(sync), None));
            assert!(state.get_is_deferred_context(asynchronous, state.kind_of(asynchronous), None));
            assert!(state.get_is_deferred_context(deferred, state.kind_of(deferred), None));
        },
    );
}

#[test]
fn missing_name_with_message_emits_plain_2304() {
    with_program_state(
        &[("a.ts", "var v: number;\n")],
        &CompilerOptions::default(),
        |state| {
            let v = identifier_named(state, "v");
            let message = state.cannot_find_name_diagnostic_for_name(v);
            let resolved = state
                .resolve_name(
                    Some(v),
                    "nope",
                    SymbolFlags::VALUE,
                    Some(message),
                    true,
                    false,
                )
                .expect("resolve_name");
            assert_eq!(resolved, None);
            let codes: Vec<u32> = state.diagnostics.iter().map(|d| d.code()).collect();
            assert_eq!(codes, [2304]);
        },
    );
}

#[test]
fn misspelled_exports_and_class_type_parameters_keep_suggestions() {
    // Fresh TypeScript 6.0.3 CLI observations report TS2552 with these
    // candidates even though ordinary lookup cannot find the misspelled name.
    // Load the standard types so missing globals do not exhaust the spelling
    // suggestion budget during checker initialization.
    let libs = [InputFile::new(
        "lib.es5.d.ts".to_owned(),
        std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../vendor/typescript-native/7.1.0-dev-aa814927/upstream/tsc/internal/bundled/libs/lib.es5.d.ts"
        ))
        .expect("vendored lib.es5.d.ts"),
    )];
    for (source, misspelled, suggested) in [
        (
            "export interface Vegetable { id: number; }\nexport const value: Vegetabl = { id: 1 };\n",
            "Vegetabl",
            "Vegetable",
        ),
        (
            "export class Box<LongTypeParameter> { value?: LongTypeParamter; }\n",
            "LongTypeParamter",
            "LongTypeParameter",
        ),
    ] {
        let result = check_program_with_libs(
            &libs,
            &[InputFile::new("a.ts".to_owned(), source.to_owned())],
            &CompilerOptions::default(),
        );
        let errors: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.category() == DiagnosticCategory::Error)
            .collect();
        assert_eq!(errors.len(), 1, "{source}: {:?}", result.diagnostics);
        assert_eq!(errors[0].code(), 2552, "{source}: {errors:?}");
        assert_eq!(
            errors[0].message_text().to_string_lossy(),
            format!("Cannot find name '{misspelled}'. Did you mean '{suggested}'?")
        );
    }
}

#[test]
fn unchecked_js_spelling_rows_publish_as_suggestions() {
    let lib_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../vendor/typescript-native/7.1.0-dev-aa814927/upstream/tsc/internal/bundled/libs/lib.es5.d.ts"
    );
    let result = check_program_with_libs(
        &[InputFile::new(
            "lib.es5.d.ts".to_owned(),
            std::fs::read_to_string(lib_path).expect("vendored lib.es5.d.ts"),
        )],
        &[InputFile::new(
            "a.js".to_owned(),
            "export var inModule = 1;\n\
                   inmodule.toFixed();\n\
                   var object = { spaaace: 3 };\n\
                   object.spaace;\n"
                .to_owned(),
        )],
        &CompilerOptions {
            allow_js: true,
            ..CompilerOptions::default()
        },
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| (
                diagnostic.code(),
                diagnostic.category(),
                diagnostic.related.len(),
            ))
            .collect::<Vec<_>>(),
        [
            (2570, DiagnosticCategory::Suggestion, 0),
            (2568, DiagnosticCategory::Suggestion, 1),
        ]
    );
}

#[test]
fn value_only_symbol_reports_2749_in_type_position() {
    let result = check_program(
        &[InputFile::new(
            "a.ts".to_owned(),
            "const value = 1;\ntype Bad = value;\nclass Both {}\ntype Good = Both;\n".to_owned(),
        )],
        &CompilerOptions::default(),
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| (
                diagnostic.code(),
                diagnostic.start.unwrap_or(u32::MAX),
                diagnostic.length.unwrap_or(u32::MAX),
            ))
            .collect::<Vec<_>>(),
        [(2749, 28, 5)]
    );
}

#[test]
fn type_only_symbol_reports_the_type_as_value_alternate() {
    let result = check_program(
        &[InputFile::new(
            "a.ts".to_owned(),
            "interface Only {}\nOnly;\nclass Both {}\nBoth;\ninterface Promise {}\nPromise;\n"
                .to_owned(),
        )],
        &CompilerOptions::default(),
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code())
            .collect::<Vec<_>>(),
        [2693, 2585]
    );
}

#[test]
fn class_and_interface_import_alias_targets_report_2702() {
    let result = check_program(
        &[InputFile::new(
            "a.ts".to_owned(),
            "class C {}\nimport c = C;\ninterface I {}\nimport i = I;\n".to_owned(),
        )],
        &CompilerOptions::default(),
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code())
            .collect::<Vec<_>>(),
        [2702, 2702]
    );
}

#[test]
fn value_only_namespace_roots_fall_through_to_2503() {
    let result = check_program(
        &[InputFile::new(
            "a.ts".to_owned(),
            "var V = 1;\n\
                   import v = V;\n\
                   declare namespace lf {\n\
                     interface Transaction {\n\
                       attach(query: query.Builder): void;\n\
                     }\n\
                   }\n"
            .to_owned(),
        )],
        &CompilerOptions::default(),
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code())
            .collect::<Vec<_>>(),
        [2503, 2503]
    );
}

#[test]
fn empty_internal_namespaces_resolve_through_cross_file_alias_collisions() {
    let result = check_program(
        &[
            InputFile::new(
                "a.ts".to_owned(),
                "namespace P { }\nimport p = P;\nvar q;\n".to_owned(),
            ),
            InputFile::new(
                "b.ts".to_owned(),
                "namespace Q { }\nimport q = Q;\nvar p;\n".to_owned(),
            ),
        ],
        &CompilerOptions::default(),
    );
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
}

#[test]
fn empty_internal_namespace_resolves_for_a_same_file_alias() {
    let result = check_program(
        &[InputFile::new(
            "a.ts".to_owned(),
            "namespace P { }\nimport p = P;\n".to_owned(),
        )],
        &CompilerOptions::default(),
    );
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
}

#[test]
fn internal_import_equals_qualified_name_uses_namespace_meaning_without_a_value_error() {
    let source = concat!(
        "namespace x {\n",
        "    interface c {\n",
        "    }\n",
        "}\n",
        "declare export import a = x.c;\n",
        "var b: a;\n",
    );
    let result = check_program(
        &[InputFile::new("/main.ts".to_owned(), source.to_owned())],
        &CompilerOptions::default(),
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .filter(|diagnostic| matches!(diagnostic.code(), 1029 | 2694 | 2708))
            .map(|diagnostic| (
                diagnostic.code(),
                diagnostic.start.unwrap_or(u32::MAX),
                diagnostic.length.unwrap_or(u32::MAX),
            ))
            .collect::<Vec<_>>(),
        [(1029, 48, 6), (2694, 68, 1)]
    );
}

#[test]
fn namespace_used_directly_reports_value_and_type_alternates() {
    let result = check_program(
        &[InputFile::new(
            "a.ts".to_owned(),
            "namespace N { export interface I {} }\nN;\ntype T = N;\n".to_owned(),
        )],
        &CompilerOptions::default(),
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code())
            .collect::<Vec<_>>(),
        [2708, 2709]
    );
}

#[test]
fn external_module_umd_value_reference_is_error_or_suggestion() {
    let files = [
        InputFile::new(
            "umd.d.ts".to_owned(),
            "export as namespace Foo;\nexport const value: number;\n".to_owned(),
        ),
        InputFile::new(
            "a.ts".to_owned(),
            "export {};\nconst value = Foo;\n".to_owned(),
        ),
    ];
    let categories = |options: &CompilerOptions| {
        check_program(&files, options)
            .diagnostics
            .into_iter()
            .filter(|diagnostic| diagnostic.code() == 2686)
            .map(|diagnostic| diagnostic.category())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        categories(&CompilerOptions::default()),
        [DiagnosticCategory::Error]
    );
    assert_eq!(
        categories(&CompilerOptions {
            allow_umd_global_access: Some(true),
            ..CompilerOptions::default()
        }),
        [DiagnosticCategory::Suggestion]
    );
    let suppressed = check_program(
        &[
            InputFile::new(
                "umd.d.ts".to_owned(),
                "export as namespace Foo;\nexport const value: number;\n".to_owned(),
            ),
            InputFile::new(
                "a.ts".to_owned(),
                "export {};\n// @ts-ignore\nconst value = Foo;\n".to_owned(),
            ),
        ],
        &CompilerOptions::default(),
    );
    assert!(!suppressed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code() == 2686));
}

#[test]
fn type_only_alias_value_uses_report_origin_and_preserve_type_sites() {
    let result = check_program(
        &[
            InputFile::new("/a.ts".to_owned(), "export class A {}\n".to_owned()),
            InputFile::new(
                "/b.ts".to_owned(),
                "import type { A } from './a';\n\
                       new A();\n\
                       const shorthand = { A };\n\
                       type T = A;\n\
                       type Q = typeof A;\n\
                       interface I extends A {}\n\
                       class C implements A {}\n"
                    .to_owned(),
            ),
        ],
        &CompilerOptions::default(),
    );
    let diagnostics = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code() == 1361)
        .collect::<Vec<_>>();
    assert_eq!(diagnostics.len(), 2);
    assert!(diagnostics.iter().all(|diagnostic| {
        diagnostic
            .file_name
            .as_ref()
            .map(|value| value.as_js().as_str().expect("scalar name observation"))
            == Some("/b.ts")
            && diagnostic
                .message_text()
                .as_str()
                .expect("scalar diagnostic observation")
                == "'A' cannot be used as a value because it was imported using 'import type'."
            && diagnostic.related.len() == 1
            && diagnostic.related[0]
                .file_name
                .as_ref()
                .map(|value| value.as_js().as_str().expect("scalar name observation"))
                == Some("/b.ts")
            && diagnostic.related[0].message.code == 1376
    }));
}

#[test]
fn checked_js_type_only_export_value_use_is_explicitly_published() {
    let result = check_program(
        &[
            InputFile::new("/a.js".to_owned(), "export class A {}\n".to_owned()),
            InputFile::new("/b.js".to_owned(), "export type * from './a';\n".to_owned()),
            InputFile::new(
                "/c.js".to_owned(),
                "import { A } from './b';\nA;\n".to_owned(),
            ),
        ],
        &CompilerOptions {
            allow_js: true,
            check_js: Some(true),
            module: Some(1),
            target: Some(2),
            ..CompilerOptions::default()
        },
    );
    let diagnostic = result
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == 1362)
        .expect("checked-JS TS1362");
    assert_eq!(
        (
            diagnostic
                .file_name
                .as_ref()
                .map(|value| value.as_js().as_str().expect("scalar name observation")),
            diagnostic
                .message_text()
                .as_str()
                .expect("scalar diagnostic observation"),
            diagnostic.related.len(),
            diagnostic.related[0]
                .file_name
                .as_ref()
                .map(|value| value.as_js().as_str().expect("scalar name observation")),
            diagnostic.related[0].message.code,
        ),
        (
            Some("/c.js"),
            "'A' cannot be used as a value because it was exported using 'export type'.",
            1,
            Some("/b.js"),
            1377,
        )
    );
}

#[test]
fn qualified_value_only_symbol_reports_2749_for_the_full_name() {
    let result = check_program(
        &[InputFile::new("a.ts".to_owned(), "interface Object {}\nnamespace N { export const value = 1; export interface Both {} }\ntype Bad = N.value;\ntype Good = N.Both;\n"
                .to_owned())],
        &CompilerOptions::default(),
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| (
                diagnostic.code(),
                diagnostic.start.unwrap_or(u32::MAX),
                diagnostic.length.unwrap_or(u32::MAX),
            ))
            .collect::<Vec<_>>(),
        [(2749, 96, 7)]
    );
}

#[test]
fn qualified_enum_value_property_reports_2749_via_its_value_type() {
    let text = "interface Object { toString(): string }\n\
                enum Color { Red }\n\
                type Bad = Color.Red.toString;\n\
                type Good = typeof Color.Red.toString;\n";
    let result = check_program(
        &[InputFile::new("a.ts".to_owned(), text.to_owned())],
        &CompilerOptions::default(),
    );
    let diagnostics = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code() == 2749)
        .map(|diagnostic| {
            (
                diagnostic.start.unwrap_or(u32::MAX),
                diagnostic.length.unwrap_or(u32::MAX),
                diagnostic
                    .message_text()
                    .as_str()
                    .expect("scalar diagnostic observation")
                    .to_owned(),
            )
        })
        .collect::<Vec<_>>();
    let start = text.find("Color.Red.toString;").expect("bad type name") as u32;
    assert_eq!(
        diagnostics,
        [(
            start,
            "Color.Red.toString".len() as u32,
            "'Color.Red.toString' refers to a value, but is being used as a type here. Did you mean 'typeof Color.Red.toString'?".to_owned(),
        )]
    );
}

#[test]
fn mixed_checked_js_keeps_value_misses_but_shields_jsdoc_type_misses() {
    let result = check_program(
        &[
            InputFile::new("a.js".to_owned(), "missingValue;\n/** @typedef {{ nested: { value: number } }} Hidden */\nCtor.prototype = {};\n"
                    .to_owned()),
            InputFile::new("b.ts".to_owned(), "type T = Hidden;\nmissingTs;\n".to_owned()),
        ],
        &CompilerOptions {
            allow_js: true,
            check_js: Some(true),
            ..CompilerOptions::default()
        },
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|diagnostic| (
                diagnostic
                    .file_name
                    .as_ref()
                    .map(|value| value.as_js().as_str().expect("scalar name observation"))
                    .unwrap_or_default(),
                diagnostic.code(),
                diagnostic.start.unwrap_or(u32::MAX),
            ))
            .collect::<Vec<_>>(),
        // tsgo declares no container for `Ctor.prototype = {}`: its root is
        // an unresolved name like any other.
        [("a.js", 2304, 0), ("a.js", 2304, 69), ("b.ts", 2304, 17)]
    );
}

#[test]
fn diagnostics_preserve_escaped_identifier_spelling() {
    let result = check_program(
        &[InputFile::new(
            "a.ts".to_owned(),
            "let \\u0078x: number;\n\\u0078x;\n\\u005F01234;\n".to_owned(),
        )],
        &CompilerOptions {
            strict_null_checks: Some(true),
            ..CompilerOptions::default()
        },
    );
    assert_eq!(
        result
            .diagnostics
            .iter()
            .filter(|diagnostic| matches!(diagnostic.code(), 2304 | 2454))
            .map(|diagnostic| (
                diagnostic.code(),
                diagnostic
                    .message_text()
                    .as_str()
                    .expect("scalar diagnostic observation")
            ))
            .collect::<Vec<_>>(),
        [
            (2454, "Variable '\\u0078x' is used before being assigned."),
            (2304, "Cannot find name '\\u005F01234'."),
        ]
    );
}
