use crate::{check_program_with_libs_at, CheckResult, InputFile};
use tsc_types::CompilerOptions;

fn focused_default_library() -> InputFile {
    InputFile::new(
        "/lib.d.ts",
        concat!(
            "interface IArguments {}\n",
            "interface Array<T> {}\n",
            "interface Object {}\n",
            "interface Function {}\n",
            "interface CallableFunction extends Function {}\n",
            "interface NewableFunction extends Function {}\n",
            "interface String {}\n",
            "interface Number {}\n",
            "interface Boolean {}\n",
            "interface RegExp {}\n",
        ),
    )
}

fn check(files: &[InputFile], stable_type_ordering: Option<bool>) -> CheckResult {
    let libs = [focused_default_library()];
    let options = CompilerOptions {
        strict: Some(true),
        stable_type_ordering,
        ..CompilerOptions::default()
    };
    check_program_with_libs_at(&libs, files, &options, "/")
}

fn messages(result: &CheckResult) -> Vec<String> {
    result
        .diagnostics
        .iter()
        .map(|diagnostic| {
            diagnostic
                .message_text()
                .as_str()
                .expect("message text is UTF-8")
                .to_owned()
        })
        .collect()
}

const BOX: &str = "interface Box<out A> { readonly box: (_: never) => A }\n";

/// tsc 6.0.3's default order is the type creation order; `stableTypeOrdering`
/// (tsc 6.0.3's preview of the TypeScript 7 order, which tsc-rs's own
/// TypeScript 7.1 profile applies unless the option is set to false) ranks
/// the two references by their type arguments, `string` (TypeFlags 32)
/// before `number` (64), whichever was created first.
#[test]
fn stable_type_ordering_orders_union_members_by_content_not_by_creation() {
    for (declarations, default_order) in [
        (
            "declare const n: Box<number>\ndeclare const s: Box<string>\n",
            "Box<number> | Box<string>",
        ),
        (
            "declare const s: Box<string>\ndeclare const n: Box<number>\n",
            "Box<string> | Box<number>",
        ),
    ] {
        let text = format!(
            "{BOX}{declarations}declare const cond: boolean\nconst r: never = cond ? n : s\n"
        );
        let files = [InputFile::new("/main.ts", text)];

        let creation_order = messages(&check(&files, Some(false)));
        assert_eq!(
            creation_order,
            [format!(
                "Type '{default_order}' is not assignable to type 'never'."
            )],
            "creation order for {declarations:?}"
        );

        for configured in [Some(true), None] {
            let stable = messages(&check(&files, configured));
            assert_eq!(
                stable,
                [
                    "Type 'Box<string> | Box<number>' is not assignable to type 'never'."
                        .to_owned()
                ],
                "stable order for {declarations:?} with {configured:?}"
            );
        }
    }
}

/// The inference of `tapError`'s success type from the union
/// `Effect<A1, E1, R1> | Effect<void, never, never>` (effect's Stream.ts)
/// picks the first candidate. In the default order that is whichever type
/// was created first, so tsc itself errors when the `void` declaration is
/// checked after its use; the stable order ranks `void` before a type
/// parameter and the program checks the same way in either file order.
#[test]
fn stable_type_ordering_makes_inference_independent_of_file_order() {
    let effect = InputFile::new(
        "/effect.ts",
        concat!(
            // The elaboration of a failing arrow function body asks for the
            // global `Promise` (createPromiseType); this program has no
            // library, so it declares one.
            "interface Promise<T> { readonly promised: T }\n",
            "interface Variance<A, E, R> {\n",
            "  _A: (_: never) => A\n",
            "  _E: (_: never) => E\n",
            "  _R: (_: never) => R\n",
            "}\n",
            "interface Effect<out A, out E = never, out R = never> {\n",
            "  readonly effect: Variance<A, E, R>\n",
            "}\n",
            "interface Stream<out A, out E = never, out R = never> {\n",
            "  readonly stream: Variance<A, E, R>\n",
            "}\n",
            "declare function tapError<A, E, R, A2, E2, R2>(\n",
            "  self: Stream<A, E, R>,\n",
            "  f: (error: E) => Effect<A2, E2, R2>\n",
            "): Stream<A, E | E2, R | R2>\n",
        ),
    );
    let use_site = InputFile::new(
        "/use.ts",
        concat!(
            "const tapErrorIf = <A, E, R, A1, E1, R1>(\n",
            "  self: Stream<A, E, R>,\n",
            "  f: (e: E) => Effect<A1, E1, R1>,\n",
            "  p: (e: E) => boolean\n",
            "): Stream<A, E | E1, R | R1> =>\n",
            "  tapError(self, (error) => p(error) ? f(error) : voidEffect)\n",
        ),
    );
    let void_declaration = InputFile::new("/void.ts", "declare const voidEffect: Effect<void>\n");

    let void_first = [effect.clone(), void_declaration.clone(), use_site.clone()];
    let void_last = [effect, use_site, void_declaration];

    // tsc 6.0.3 without the option: clean with the declaration first, the
    // creation-order error with it last.
    assert_eq!(
        messages(&check(&void_first, Some(false))),
        Vec::<String>::new()
    );
    let default_void_last = messages(&check(&void_last, Some(false)));
    assert_eq!(default_void_last.len(), 1, "{default_void_last:?}");
    assert!(
        default_void_last[0].starts_with(
            "Type 'Effect<A1, E1, R1> | Effect<void, never, never>' is not assignable to type 'Effect<A1, E1, R1>'."
        ),
        "{default_void_last:?}"
    );

    // tsc 6.0.3 --stableTypeOrdering, and tsc-rs's default: clean in both
    // orders.
    for configured in [Some(true), None] {
        assert_eq!(
            messages(&check(&void_first, configured)),
            Vec::<String>::new()
        );
        assert_eq!(
            messages(&check(&void_last, configured)),
            Vec::<String>::new()
        );
    }
}

/// tsgo orders string literal types, tuple element labels and symbol names
/// with `strings.Compare` on its Go strings: byte (code point) order, not
/// JavaScript's UTF-16 order. The two differ for a character above U+FFFF
/// against one in U+E000..=U+FFFF; lone surrogates sort by their code point.
/// The expected texts are tsgo 7.1.0-dev `aa814927`'s messages.
#[test]
fn stable_type_ordering_compares_texts_in_code_point_order() {
    for (source, expected) in [
        (
            "const u: \"\\u{1F600}\" | \"\\uFFFF\" | \"\\uE000\" | \"a\" | \"\\u{10000}\" = 1;\n",
            "Type '1' is not assignable to type '\"a\" | \"\u{E000}\" | \"\u{FFFF}\" | \"\u{10000}\" | \"\u{1F600}\"'.",
        ),
        (
            "const u: \"\\uD800\" | \"\\uE000\" | \"\\uD7FF\" | \"\\u{1F600}\" | \"\\uDC00\" | \"\\uD83D\\uDE00\" | \"\\uFFFD\" = 1;\n",
            "Type '1' is not assignable to type '\"\u{D7FF}\" | \"\\uD800\" | \"\\uDC00\" | \"\u{E000}\" | \"\u{FFFD}\" | \"\u{1F600}\"'.",
        ),
        (
            "const t: [\u{1D465}: string] | [\u{FF41}: string] | [b: string] = 1;\n",
            "Type 'number' is not assignable to type '[b: string] | [\u{FF41}: string] | [\u{1D465}: string]'.",
        ),
    ] {
        let files = [InputFile::new("/main.ts", source)];
        assert_eq!(
            messages(&check(&files, None)),
            [expected.to_owned()],
            "{source:?}"
        );
    }
}

/// createTypeofType (50137): the option sorts the `typeof` facts.
#[test]
fn stable_type_ordering_sorts_the_typeof_union() {
    let files = [InputFile::new(
        "/main.ts",
        "declare const value: unknown\nconst t: never = typeof value\n",
    )];
    assert_eq!(
        messages(&check(&files, Some(false))),
        ["Type '\"string\" | \"number\" | \"bigint\" | \"boolean\" | \"symbol\" | \"undefined\" | \"object\" | \"function\"' is not assignable to type 'never'.".to_owned()]
    );
    for configured in [Some(true), None] {
        assert_eq!(
            messages(&check(&files, configured)),
            ["Type '\"bigint\" | \"boolean\" | \"function\" | \"number\" | \"object\" | \"string\" | \"symbol\" | \"undefined\"' is not assignable to type 'never'.".to_owned()]
        );
    }
}

#[test]
fn literal_regularization_entry_preserves_fresh_twins_and_union_identity() {
    fn observe(worker: bool) -> (Vec<tsc_types::TypeId>, usize, u64) {
        crate::state::test_support::with_program_state(
            &[("a.ts", "let x: string;")],
            &CompilerOptions::default(),
            |state| {
                let literal = state.tables.get_string_literal_type("x");
                let fresh = state.tables.get_fresh_type_of_literal_type(literal);
                let other = state.tables.get_number_literal_type(1.0);
                let mixed = state.get_union_type(&[fresh, other]).unwrap();
                let regular = state.get_union_type(&[literal, other]).unwrap();
                let inputs = [
                    state.tables.intrinsics.string,
                    state.tables.intrinsics.unknown,
                    state.empty_object_type,
                    literal,
                    fresh,
                    mixed,
                    regular,
                ];
                let mut outputs = Vec::new();
                for _ in 0..2 {
                    for &ty in &inputs {
                        outputs.push(if worker {
                            state.regular_type_of_literal_type_worker(ty)
                        } else {
                            state.regular_type_of_literal_type(ty)
                        });
                    }
                }
                assert_eq!(outputs[3], literal);
                assert_eq!(outputs[4], literal);
                assert_eq!(outputs[5], regular);
                assert_eq!(outputs[6], regular);
                (outputs, state.tables.len(), state.total_instantiation_count)
            },
        )
    }
    assert_eq!(observe(false), observe(true));
}

#[test]
fn declaration_ranges_match_inclusive_containment_in_any_visit_order() {
    let input = [
        (12, 15),
        (5, 9),
        (8, 22),
        (8, 10),
        (3, 4),
        (22, 22),
        (30, 40),
        (12, 17),
    ];
    for range_count in 0..=input.len() {
        let source = &input[..range_count];
        for member_count in [4, 64] {
            let mut scratch = source.to_vec();
            let mut ranges = super::DeclarationRanges::new(&mut scratch, member_count);
            for pos in (0..=42).rev().chain(0..=42) {
                for end in 0..=42 {
                    assert_eq!(
                        ranges.contains(pos, end),
                        source
                            .iter()
                            .any(|&(start, stop)| start <= pos && end <= stop)
                    );
                }
            }
        }
    }
}

#[test]
fn member_order_groups_declared_inherited_and_synthetic_symbols() {
    use tsc_types::{EscapedName, SymbolFlags};
    let options = CompilerOptions {
        stable_type_ordering: Some(true),
        ..Default::default()
    };
    crate::state::test_support::with_program_state(
        &[
            ("a.ts", "interface Parent { inherited: number }"),
            (
                "b.ts",
                "declare const paddingOutsideTheParentRange: number;\n\
                      interface Child extends Parent { z: string; a: boolean }\n\
                      declare let child: Child;",
            ),
        ],
        &options,
        |state| {
            let node =
                crate::relpin::find_probe_annotation(state.binder.source(1), "child").unwrap();
            let ty = state.get_type_from_type_node(node).unwrap();
            let container = state.tables.type_of(ty).symbol.unwrap();
            let members = state.get_properties_of_type_full(ty).unwrap();
            let find = |name: &str| {
                *members
                    .iter()
                    .find(|&&id| state.binder.symbol(id).escaped_name.identifier_text() == name)
                    .unwrap()
            };
            let (inherited, z, a) = (find("inherited"), find("z"), find("a"));
            let last = state.binder.create_symbol(
                SymbolFlags::PROPERTY,
                EscapedName::from_identifier_escaped_text("d"),
            );
            let first = state.binder.create_symbol(
                SymbolFlags::PROPERTY,
                EscapedName::from_identifier_escaped_text("c"),
            );
            let mut ids = [last, inherited, a, first, z];
            state.order_named_members_if_stable(&mut ids, Some(container));
            assert_eq!(ids, [z, a, inherited, first, last]);
            state.sort_symbols_if_stable(&mut ids);
            assert_eq!(ids, [inherited, z, a, first, last]);
        },
    );
}

#[test]
fn member_order_reuses_positions_only_when_every_declaration_matches() {
    use super::MemberPermutation;
    use crate::member_table::{FrozenMembers, MemberTable};
    use crate::state::SymbolIds;

    let options = CompilerOptions {
        stable_type_ordering: Some(true),
        ..Default::default()
    };
    crate::state::test_support::with_program_state(
        &[(
            "a.ts",
            "interface Parent<T> { parent: T }
            interface Child<T> extends Parent<T> {
                a:T; b:T; c:T; d:T; e:T; f:T; g:T; h:T; i:T; j:T; k:T;
                l:T; m:T; n:T; o:T; p:T; q:T; r:T; s:T; t:T; u:T; v:T;
            }
            declare let first: Child<number>, second: Child<string>;",
        )],
        &options,
        |state| {
            let mut examples = Vec::new();
            for name in ["first", "second"] {
                let node =
                    crate::relpin::find_probe_annotation(state.binder.source(0), name).unwrap();
                let ty = state.get_type_from_type_node(node).unwrap();
                let container = state.tables.type_of(ty).symbol;
                let expected = state.get_properties_of_type_full(ty).unwrap();
                let mut table = MemberTable::with_capacity(expected.len());
                for &member in expected.iter().rev() {
                    table.insert(&state.binder, member);
                }
                examples.push((container, FrozenMembers::from(table), expected));
            }
            let [(container, first, expected1), (other, second, expected2)] = &examples[..] else {
                unreachable!()
            };
            assert_eq!(container, other);
            assert_ne!(first.symbols(), second.symbols());
            let idx = MemberPermutation::slot(&state.binder, first.symbols(), *container).unwrap();
            let sorted = state.order_named_member_list(first, first.symbol_list(), *container);
            assert_eq!(&*sorted, &**expected1);
            let buffers = state.named_member_order_buffers.take();
            let entry = &buffers.recent[idx];
            assert!(entry.matches(&state.binder, second.symbols(), *container));
            let mut changed = second.symbols().to_vec();
            changed.swap(1, 2);
            assert!(!entry.matches(&state.binder, &changed, *container));
            assert!(!entry.matches(&state.binder, second.symbols(), None));
            state.named_member_order_buffers.set(buffers);
            let sorted = state.order_named_member_list(second, second.symbol_list(), *container);
            assert_eq!(&*sorted, &**expected2);
            // A repeated declaration makes a position tie. Both IDs must
            // survive this sort but no permutation may be retained.
            changed[1] = changed[2];
            let tied = SymbolIds::from(changed.clone());
            state.order_named_members_if_stable(&mut changed, *container);
            assert_eq!(
                &*state.order_named_member_list(second, tied, *container),
                &*changed
            );
            let buffers = state.named_member_order_buffers.take();
            assert!(buffers.recent[idx].order.is_empty());
        },
    );
}

#[test]
fn optional_slots_distinguish_missing_properties_and_undefined_parameters() {
    for strict in [false, true] {
        for stable in [false, true] {
            let options = CompilerOptions {
                strict_null_checks: Some(strict),
                exact_optional_property_types: Some(strict),
                stable_type_ordering: Some(stable),
                ..CompilerOptions::default()
            };
            crate::state::test_support::with_program_state(&[("a.ts", "")], &options, |state| {
                let number = state.tables.intrinsics.number;
                for is_property in [false, true] {
                    assert_eq!(state.add_optionality(number, is_property, false), number);
                    let ty = state.add_optionality(number, is_property, true);
                    if strict {
                        let marker = if is_property {
                            state.tables.intrinsics.undefined_or_missing
                        } else {
                            state.tables.intrinsics.undefined
                        };
                        assert_eq!(state.tables.members_of(ty), &[marker, number]);
                        assert_eq!(state.add_optionality(ty, is_property, true), ty);
                    } else {
                        assert_eq!(ty, number);
                    }
                }
            });
        }
    }
}
