use tsc_binder::bind_source_file;
use tsc_syntax::{parse_published_source_file, ParseOptions, ScriptKind};
use tsc_types::{
    CompilerOptions, ElementFlags, IntersectionState, RelationComparisonResult, TupleTargetFlags,
};

use super::{RelationCaches, RelationKey, RelationKind};
use crate::state::CheckerState;

fn with_state<R>(run: impl FnOnce(&mut CheckerState) -> R) -> R {
    let options = CompilerOptions::default();
    let mut source = parse_published_source_file(
        "relate-test.ts".to_owned(),
        String::new(),
        ParseOptions {
            script_kind: ScriptKind::Ts,
            ..ParseOptions::default()
        },
        None,
    );
    let binder = bind_source_file(&mut source);
    let mut state = CheckerState::new(binder.source, &binder, &options);
    run(&mut state)
}

#[test]
fn relation_caches_are_per_relation() {
    let mut caches = RelationCaches::default();
    let key = RelationKey::Pair {
        source: 1,
        target: 2,
        intersection: 0,
    };
    assert_eq!(key.to_string(), "1,2");
    caches
        .cache_mut(RelationKind::Assignable)
        .insert(key.clone(), RelationComparisonResult::SUCCEEDED);
    assert!(caches.cache(RelationKind::Assignable).contains_key(&key));
    for relation in RelationKind::ALL {
        if relation != RelationKind::Assignable {
            assert!(
                !caches.cache(relation).contains_key(&key),
                "{relation:?} must not share the assignable cache"
            );
        }
    }
}

#[test]
fn relation_cache_preserves_full_keys_and_replacement_verdicts() {
    let mut caches = RelationCaches::default();
    let cache = caches.cache_mut(RelationKind::Assignable);
    let mut reference = rustc_hash::FxHashMap::default();
    assert!(cache.is_empty());
    // Exercise every bit of each Pair field, including signed intersection
    // states, and Generic texts that resemble Pair spellings.
    let mut keys = vec![RelationKey::Pair {
        source: 0,
        target: 0,
        intersection: 0,
    }];
    for bit in 0..32 {
        keys.extend([
            RelationKey::Pair {
                source: 1 << bit,
                target: 0,
                intersection: 0,
            },
            RelationKey::Pair {
                source: 0,
                target: 1 << bit,
                intersection: 0,
            },
            RelationKey::Pair {
                source: 0,
                target: 0,
                intersection: (1u32 << bit) as i32,
            },
        ]);
    }
    keys.extend([
        RelationKey::Pair {
            source: u32::MAX,
            target: u32::MAX,
            intersection: -1,
        },
        RelationKey::Generic("0,0".into()),
        RelationKey::Generic("*0,0".into()),
        RelationKey::Generic("0,0:2".into()),
        RelationKey::Generic("0=0,1=0".into()),
        RelationKey::Generic("*0=0,1=0".into()),
    ]);
    for (index, key) in keys.iter().enumerate() {
        let verdict = if index % 2 == 0 {
            RelationComparisonResult::SUCCEEDED
        } else {
            RelationComparisonResult::FAILED
        };
        assert_eq!(
            cache.insert(key.clone(), verdict),
            reference.insert(key.clone(), verdict)
        );
    }
    assert_eq!(cache.len(), keys.len());
    assert!(!cache.is_empty());
    for key in &keys {
        assert_eq!(cache.get(key), reference.get(key).copied());
        assert!(cache.contains_key(key));
        assert_eq!(
            cache.insert(key.clone(), RelationComparisonResult::SUCCEEDED),
            reference.insert(key.clone(), RelationComparisonResult::SUCCEEDED)
        );
        assert_eq!(cache.get(key), reference.get(key).copied());
    }
    assert_eq!(cache.len(), reference.len());
    assert_eq!(cache.values().count(), reference.len());
    for missing in [
        RelationKey::Pair {
            source: u32::MAX,
            target: u32::MAX,
            intersection: 0,
        },
        RelationKey::Generic("*0,0:2".into()),
    ] {
        assert_eq!(cache.get(&missing), reference.get(&missing).copied());
        assert!(!cache.contains_key(&missing));
    }
}

#[test]
fn relation_keys_swap_ids_for_identity_only() {
    with_state(|state| {
        let string = state.tables.intrinsics.string;
        let number = state.tables.intrinsics.number;
        let (small, large) = if string.index() < number.index() {
            (string, number)
        } else {
            (number, string)
        };
        let identity = state
            .get_relation_key(
                large,
                small,
                IntersectionState::NONE,
                RelationKind::Identity,
                false,
            )
            .expect("relation key");
        assert_eq!(
            identity.to_string(),
            format!("{},{}", small.index(), large.index())
        );
        let assignable = state
            .get_relation_key(
                large,
                small,
                IntersectionState::NONE,
                RelationKind::Assignable,
                false,
            )
            .expect("relation key");
        assert_eq!(
            assignable.to_string(),
            format!("{},{}", large.index(), small.index())
        );
        let suffixed = state
            .get_relation_key(
                small,
                large,
                IntersectionState::TARGET,
                RelationKind::Assignable,
                false,
            )
            .expect("relation key");
        assert_eq!(
            suffixed.to_string(),
            format!("{},{}:2", small.index(), large.index())
        );
    });
}

#[test]
fn generic_reference_keys_use_backrefs() {
    with_state(|state| {
        // A tuple TARGET is a self-reference whose arguments are
        // its synthesized (unconstrained) type parameters — the
        // one M3-constructible generic-reference shape.
        let target = state.tables.get_tuple_target_type(
            None,
            TupleTargetFlags::new(&[ElementFlags::REQUIRED, ElementFlags::OPTIONAL])
                .expect("required/optional tuple is not single-rest"),
            false,
            None,
        );
        let key = state
            .get_relation_key(
                target,
                target,
                IntersectionState::NONE,
                RelationKind::Assignable,
                false,
            )
            .expect("relation key");
        // Shared type-parameter indices across both sides.
        assert_eq!(
            key.to_string(),
            format!("{}=0=1,{}=0=1", target.index(), target.index())
        );
        // A concrete tuple reference is NOT a generic reference:
        // plain id-pair key.
        let number = state.tables.intrinsics.number;
        let string = state.tables.intrinsics.string;
        let concrete = state
            .create_normalized_type_reference_forced(target, &[number, string])
            .expect("tuple reference");
        let key = state
            .get_relation_key(
                concrete,
                concrete,
                IntersectionState::NONE,
                RelationKind::Assignable,
                false,
            )
            .expect("relation key");
        assert_eq!(
            key.to_string(),
            format!("{},{}", concrete.index(), concrete.index())
        );
    });
}

#[test]
fn enum_relation_short_circuits_on_symbol_identity() {
    // 64676-64678: identical symbols relate before any flag or
    // name test — even a symbol that is not an enum at all.
    with_state(|state| {
        let symbol = state.binder.create_symbol(
            tsc_types::SymbolFlags::NONE,
            tsc_types::EscapedName::from_escaped_value(("identity".to_owned()).into()),
        );
        assert_ne!(symbol.index() & tsc_types::TRANSIENT_SYMBOL_BIT, 0);
        assert!(state
            .is_enum_type_related_to(symbol, symbol)
            .expect("identity path never escapes"));
    });
}

#[test]
fn reporting_enum_relations_replay_cached_failures_with_typed_details() {
    let text = concat!(
        "namespace Target { export enum E { a, b, c } }\n",
        "namespace Extra { export enum E { a, b, c, d } }\n",
        "namespace Different { export enum E { a, b, c = 3 } }\n",
        "declare let target: Target.E;\n",
        "declare let extra: Extra.E;\n",
        "declare let different: Different.E;\n",
        "target = extra;\n",
        "target = different;\n",
    );
    crate::state::test_support::with_program_state(
        &[("a.ts", text)],
        &CompilerOptions::default(),
        |state| {
            state.check_source_file(0);
            let chains = state
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.file_name.is_some())
                .map(|diagnostic| {
                    (
                        diagnostic
                            .message
                            .text
                            .as_str()
                            .expect("scalar diagnostic observation")
                            .to_owned(),
                        diagnostic
                            .message
                            .next
                            .iter()
                            .map(|detail| {
                                detail
                                    .text
                                    .as_str()
                                    .expect("scalar value observation")
                                    .to_owned()
                            })
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                chains,
                [
                    (
                        "Type 'Extra.E' is not assignable to type 'Target.E'.".to_owned(),
                        vec!["Property 'd' is missing in type 'Target.E'.".to_owned()],
                    ),
                    (
                        "Type 'Different.E' is not assignable to type 'Target.E'.".to_owned(),
                        vec!["Each declaration of 'E.c' differs in its value, where '2' was expected but '3' was given.".to_owned()],
                    ),
                ]
            );
        },
    );
}

#[test]
fn constrained_type_parameters_do_not_share_backref_keys() {
    // m4-review A1: isUnconstrainedTypeParameter must FORCE
    // getConstraintOfTypeParameter (declared parameters keep the
    // constraint in the links slot). An inline-only read keys BOTH
    // generic-reference pairs below as `{Box}=0,{Box}=1`, so
    // `good`'s cached success swallows `bad`'s 2322 (tsc-probed:
    // 2322@151+3 on `bad` only, vendored 6.0.3 noLib).
    crate::state::test_support::with_program_state(
        &[(
            "a.ts",
            "interface Box<T> { value: T }\nfunction pair<T extends string, V extends T, U extends number>(a: Box<V>, b: Box<U>) {\n  const good: Box<T> = a;\n  const bad: Box<T> = b;\n  void good;\n  void bad;\n}\n",
        )],
        &CompilerOptions::default(),
        |state| {
            state.check_source_file(0);
            let rows: Vec<(u32, u32, u32)> = state
                .diagnostics
                .iter()
                .filter(|diag| diag.file_name.is_some())
                .map(|diag| {
                    (
                        diag.code(),
                        diag.start.unwrap_or(u32::MAX),
                        diag.length.unwrap_or(u32::MAX),
                    )
                })
                .collect();
            assert_eq!(rows, [(2322, 151, 3)]);
        },
    );
}

#[test]
fn relation_error_suggests_nearby_string_literal_union_member() {
    let text = "type T1 = \"string\" | \"number\" | \"boolean\";\n\
                type T2 = T1 & (\"number\" | \"boolean\");\n\
                type T3 = T1 & (\"string\" | \"boolean\");\n\
                const t1: T1 = \"strong\";\n\
                const t2: T2 = \"strong\";\n\
                const t3: T3 = \"strong\";\n";
    crate::state::test_support::with_program_state(
        &[("a.ts", text)],
        &CompilerOptions {
            // The pinned union faces are tsc 6.0.3's creation order.
            stable_type_ordering: Some(false),
            ..CompilerOptions::default()
        },
        |state| {
            state.check_source_file(0);
            let diagnostics = state
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.file_name.is_some())
                .map(|diagnostic| {
                    (
                        diagnostic.code(),
                        diagnostic
                            .message_text()
                            .as_str()
                            .expect("scalar diagnostic observation")
                            .to_owned(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                diagnostics,
                [
                    (
                        2820,
                        "Type '\"strong\"' is not assignable to type 'T1'. Did you mean '\"string\"'?"
                            .to_owned(),
                    ),
                    (
                        2322,
                        "Type '\"strong\"' is not assignable to type '\"number\" | \"boolean\"'."
                            .to_owned(),
                    ),
                    (
                        2820,
                        "Type '\"strong\"' is not assignable to type '\"string\" | \"boolean\"'. Did you mean '\"string\"'?"
                            .to_owned(),
                    ),
                ]
            );
        },
    );
}

#[test]
fn reporting_relation_retains_nested_no_common_properties_leaf() {
    crate::state::test_support::with_program_state(
        &[(
            "a.ts",
            "declare let source: { c: string };\n\
             declare let target: { a?: string } & { b?: string };\n",
        )],
        &CompilerOptions {
            strict: Some(true),
            ..CompilerOptions::default()
        },
        |state| {
            let source_node =
                crate::relpin::find_probe_annotation(state.binder.source(0), "source")
                    .expect("source annotation");
            let target_node =
                crate::relpin::find_probe_annotation(state.binder.source(0), "target")
                    .expect("target annotation");
            let source = state
                .get_type_from_type_node(source_node)
                .expect("source type");
            let target = state
                .get_type_from_type_node(target_node)
                .expect("target type");
            let output = state
                .relation_error_output_with_context(
                    source,
                    target,
                    RelationKind::Assignable,
                    None,
                    None,
                )
                .expect("relation succeeds")
                .expect("weak target is unrelated");

            assert_eq!(output.message.code, 2559);
            assert_eq!(
                output.message.text,
                "Type '{ c: string; }' has no properties in common with type '{ a?: string | undefined; } & { b?: string | undefined; }'."
            );
            assert!(output.message.next.is_empty());
        },
    );
}

#[test]
fn packed_pair_round_trips_at_bounds_and_falls_back_without_losing_result_bits() {
    use super::{packed_pair, RelationCache, RESULT_BITS};
    let mut cache = RelationCache::default();
    for source in [0, 1, (1 << 28) - 1] {
        for target in [0, 1, (1 << 28) - 1] {
            for intersection in 0..4 {
                let packed = packed_pair(source, target, intersection).unwrap();
                assert_eq!((packed & ((1 << 28) - 1)) as u32, source);
                assert_eq!(((packed >> 28) & ((1 << 28) - 1)) as u32, target);
                assert_eq!((packed >> 56) as i32, intersection);
                let key = RelationKey::Pair {
                    source,
                    target,
                    intersection,
                };
                for bits in 0..64 {
                    let value = RelationComparisonResult::from_bits(bits);
                    cache.insert(key.clone(), value);
                    assert_eq!(cache.get(&key), Some(value));
                    assert_eq!(
                        ((packed << RESULT_BITS) | bits as u64) >> RESULT_BITS,
                        packed
                    );
                }
                assert!(!cache.pairs.is_empty());
            }
        }
    }
    for (source, target, intersection) in [
        (1 << 28, 0, 0),
        (0, 1 << 28, 0),
        (u32::MAX, u32::MAX, 3),
        (0, 0, -1),
        (0, 0, 4),
        (0, 0, i32::MAX),
    ] {
        assert_eq!(packed_pair(source, target, intersection), None);
        let key = RelationKey::Pair {
            source,
            target,
            intersection,
        };
        assert_eq!(
            cache.insert(key.clone(), RelationComparisonResult::FAILED),
            None
        );
        assert_eq!(cache.get(&key), Some(RelationComparisonResult::FAILED));
    }
    let key = RelationKey::Pair {
        source: 5,
        target: 6,
        intersection: 3,
    };
    let live = super::CanonicalRelationKey::pair(5, 6, 3);
    let unusual = RelationComparisonResult::from_bits(-1);
    assert_eq!(cache.insert(key.clone(), unusual), None);
    assert_eq!(cache.get_canonical(&live), Some(unusual));
    assert_eq!(
        cache.insert_canonical(live, RelationComparisonResult::SUCCEEDED),
        Some(unusual)
    );
    assert_eq!(
        cache.insert(key.clone(), unusual),
        Some(RelationComparisonResult::SUCCEEDED)
    );
    assert_eq!(cache.get(&key), Some(unusual));
    let generic = RelationKey::Generic("*5=0,6=0:3".into());
    assert!(super::CanonicalRelationKey::Generic("*5=0,6=0:3".into()).has_constraint_marker());
    assert_eq!(
        cache.insert(generic.clone(), RelationComparisonResult::FAILED),
        None
    );
    assert_eq!(cache.get(&generic), Some(RelationComparisonResult::FAILED));
    assert_eq!(cache.get(&key), Some(unusual));
}

#[test]
fn generic_reference_keys_survive_scratch_reuse_with_distinct_intersection_states() {
    with_state(|state| {
        let target = state.tables.get_tuple_target_type(
            None,
            TupleTargetFlags::new(&[ElementFlags::REQUIRED, ElementFlags::OPTIONAL]).unwrap(),
            false,
            None,
        );
        let first = state
            .get_relation_key(
                target,
                target,
                IntersectionState::NONE,
                RelationKind::Assignable,
                false,
            )
            .unwrap();
        let second = state
            .get_relation_key(
                target,
                target,
                IntersectionState::TARGET,
                RelationKind::Assignable,
                false,
            )
            .unwrap();
        assert_ne!(first, second);
        let expected = format!("{}=0=1,{}=0=1", target.index(), target.index());
        assert_eq!(first.to_string(), expected);
        assert_eq!(second.to_string(), format!("{expected}:2"));
        state
            .relations
            .cache_mut(RelationKind::Assignable)
            .insert(first.clone(), RelationComparisonResult::SUCCEEDED);
        state
            .relations
            .cache_mut(RelationKind::Assignable)
            .insert(second.clone(), RelationComparisonResult::FAILED);
        let again = state
            .get_relation_key(
                target,
                target,
                IntersectionState::NONE,
                RelationKind::Assignable,
                false,
            )
            .unwrap();
        assert_eq!(
            state.relations.cache(RelationKind::Assignable).get(&again),
            Some(RelationComparisonResult::SUCCEEDED)
        );
        assert_eq!(
            state.relations.cache(RelationKind::Assignable).get(&second),
            Some(RelationComparisonResult::FAILED)
        );
        let (RelationKey::Generic(first), RelationKey::Generic(again)) = (first, again) else {
            panic!("generic tuple keys");
        };
        assert!(std::sync::Arc::ptr_eq(&first, &again));

        let other = state.tables.get_tuple_target_type(
            None,
            TupleTargetFlags::new(&[ElementFlags::OPTIONAL, ElementFlags::OPTIONAL]).unwrap(),
            false,
            None,
        );
        let mut identity_key = |a, b| {
            let RelationKey::Generic(text) = state
                .get_relation_key(a, b, IntersectionState::NONE, RelationKind::Identity, false)
                .unwrap()
            else {
                panic!("generic identity key");
            };
            text
        };
        assert!(std::sync::Arc::ptr_eq(
            &identity_key(target, other),
            &identity_key(other, target)
        ));
        assert!(!state.is_type_identical_to(target, other).unwrap());
        assert!(!state.is_type_identical_to(other, target).unwrap());
    });
}

#[test]
fn generic_key_parts_preserve_nested_spelling_and_signed_state() {
    use super::GenericKeyPart::{Intersection, Number, Punctuation};
    let parts = [
        Punctuation('*'),
        Number(u32::MAX),
        Punctuation('<'),
        Number(10),
        Punctuation('='),
        Number(0),
        Punctuation('>'),
        Punctuation(','),
        Number(1),
        Punctuation('-'),
        Number(10),
        Intersection(i32::MIN),
    ];
    assert_eq!(
        super::GenericKeyPart::spelling(&parts),
        "*4294967295<10=0>,1-10:-2147483648"
    );
}

#[test]
fn generic_key_spelling_matches_decimal_at_every_width_and_pair() {
    use super::GenericKeyPart::{self, Intersection, Number, Punctuation};
    let boundaries = (0..=9).flat_map(|power| {
        let value = 10u32.pow(power);
        [value - 1, value, value + 1]
    });
    for value in boundaries
        .chain(0..100)
        .chain((0..100).map(|pair| 10000 + pair * 100 + pair))
        .chain([u32::MAX])
    {
        let state = -(value as i32).saturating_abs();
        let parts = [
            Number(value),
            Punctuation('='),
            Number(0),
            Intersection(state),
        ];
        assert_eq!(
            GenericKeyPart::spelling(&parts),
            format!("{value}=0:{state}")
        );
    }
}

thread_local! {
    pub(super) static GENERIC_ARGUMENT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn relation_keys_keep_deferred_roots_as_pairs_after_forcing() {
    crate::state::test_support::with_program_state(
        &[(
            "a.ts",
            "interface Box<T> { value: T } type A = Box<number>; let v: A;",
        )],
        &CompilerOptions::default(),
        |state| {
            let node = crate::relpin::find_probe_annotation(state.binder.source(0), "v").unwrap();
            let deferred = state.get_type_from_type_node(node).unwrap();
            assert!(state.type_deferred_node(deferred).is_some());
            let tuple = state.tables.get_tuple_target_type(
                None,
                TupleTargetFlags::new(&[ElementFlags::REQUIRED]).unwrap(),
                false,
                None,
            );
            let mut deep = tuple;
            for _ in 0..8 {
                deep = state
                    .create_normalized_type_reference_forced(tuple, &[deep])
                    .unwrap();
            }
            GENERIC_ARGUMENT_VISITS.set(0);
            for target in [state.empty_object_type, deferred, deferred] {
                for (a, b) in [(deep, target), (target, deep)] {
                    let key = state
                        .get_relation_key(
                            a,
                            b,
                            IntersectionState::TARGET,
                            RelationKind::Identity,
                            false,
                        )
                        .unwrap();
                    assert_eq!(
                        key,
                        RelationKey::Pair {
                            source: a.index().min(b.index()),
                            target: a.index().max(b.index()),
                            intersection: 2
                        }
                    );
                }
                assert_eq!(GENERIC_ARGUMENT_VISITS.get(), 0);
                if target == deferred {
                    state.get_type_arguments(deferred).unwrap();
                }
            }
            assert!(matches!(
                state
                    .get_relation_key(
                        deep,
                        tuple,
                        IntersectionState::NONE,
                        RelationKind::Assignable,
                        false
                    )
                    .unwrap(),
                RelationKey::Generic(_)
            ));
            assert!(GENERIC_ARGUMENT_VISITS.get() > 0);
        },
    );
}

#[test]
fn relation_pair_probes_follow_inserts_and_wide_result_replacements() {
    use super::{pair_hash, CanonicalRelationKey, RECENT_PAIRS};
    let mut caches = RelationCaches::default();
    let cache = caches.cache_mut(RelationKind::Assignable);
    let key = CanonicalRelationKey::pair(0, 0, 0);
    let collision = (1..10000)
        .find(|&i| pair_hash(i) as usize % RECENT_PAIRS == pair_hash(0) as usize % RECENT_PAIRS)
        .unwrap();
    let other = CanonicalRelationKey::pair(collision as u32, 0, 0);
    for _ in 0..2 {
        assert_eq!(cache.probe_canonical(&key), None);
    }
    let mut prior = None;
    for value in [
        RelationComparisonResult::FAILED,
        RelationComparisonResult::from_bits(128),
        RelationComparisonResult::SUCCEEDED,
    ] {
        assert_eq!(
            cache.insert_canonical(CanonicalRelationKey::pair(0, 0, 0), value),
            prior
        );
        assert_eq!(cache.probe_canonical(&key), Some(value));
        assert_eq!(cache.probe_canonical(&other), None);
        assert_eq!(cache.probe_canonical(&key), Some(value));
        assert_eq!(cache.len(), 1);
        prior = Some(value);
    }
}
