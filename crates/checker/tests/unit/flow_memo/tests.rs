use super::*;
use crate::state::test_support::with_program_state;
use crate::state::ResolutionTarget;
use tsc_types::{CompilerOptions, FlowFlags, TypeSystemPropertyName};

fn query<'a>(state: &mut CheckerState<'a>, reference: NodeId) -> FlowQuery<'a> {
    FlowQuery::for_memo_test(state, reference)
}

fn pure() -> FrameTaint {
    FrameTaint {
        transient: UNTAINTED,
        reference: UNTAINTED,
        flags: 0,
        epoch_bound: false,
    }
}

fn identifiers(state: &CheckerState<'_>, name: &str) -> Vec<NodeId> {
    state
        .binder
        .source(0)
        .arena
        .node_ids()
        .filter(|&node| {
            state.kind_of(node) == SyntaxKind::Identifier
                && state.escaped_text_of(Some(node)) == Some(name)
        })
        .collect()
}

fn counters() -> FlowCounters {
    FlowCounters {
        instantiation_count: 7,
        ..FlowCounters::default()
    }
}

#[test]
fn borrowed_label_shapes_follow_override_replacement_and_restore() {
    use tsc_binder::flow::FlowData;

    with_program_state(
        &[("a.ts", "function f(value: number, b: boolean) { try { try { if (b) return value; value = 2; } finally { value; } } finally { value; } }")],
        &CompilerOptions::default(),
        |state| {
            let reference = *identifiers(state, "value").last().unwrap();
            let q = query(state, reference);
            let file = q.file_index();
            let arena = state.binder.flow_arena(file);
            let mut reductions = (0..arena.len() as u32)
                .map(FlowId::new)
                .filter_map(|origin| match arena.payload(origin) {
                    FlowData::ReduceLabel { target, antecedents } => Some((target, origin, antecedents)),
                    _ => None,
                });
            let (label, origin, reduced) = reductions.next().expect("first inner exit");
            let (_, replacement, replaced) = reductions
                .find(|(target, _, _)| *target == label)
                .expect("another exit from the same finally label");
            let record = arena.flow(label);
            let before = *record;
            let original = state.flow_label_antecedents(file, label);
            assert!(std::ptr::eq(original, arena.antecedents_from(record)));
            state.replace_reduce_label((file, label), Some(origin));
            let snapshot = state.flow_label_antecedents(file, label);
            assert!(std::ptr::eq(snapshot, reduced));
            let saved = state.replace_reduce_label((file, label), Some(replacement)).unwrap();
            assert!(std::ptr::eq(state.flow_label_antecedents(file, label), replaced));
            state.replace_reduce_label((file, label), Some(saved));
            let trial = state.begin_speculation();
            state.replace_reduce_label((file, label), Some(replacement));
            state.rollback_speculation(trial);
            assert!(std::ptr::eq(state.flow_label_antecedents(file, label), reduced));
            state.replace_reduce_label((file, label), None);
            assert!(std::ptr::eq(state.flow_label_antecedents(file, label), original));
            assert!(std::ptr::eq(snapshot, reduced));
            assert_eq!(*record, before);
        },
    );
}

#[test]
fn prepared_identifier_matching_preserves_results_effects_and_target_normalization() {
    let cases = [
        (
            "a.ts",
            concat!(
                "export let value: number; let { item: bound } = { item: 1 }; ",
                "function shadow(value: string) { return value; } value; bound; ",
                "(value); value!; value = 1; (0, value); const obj = { value: 1 }; ",
                "obj.value; obj['value'];"
            ),
            &["value", "bound"][..],
        ),
        (
            "a.js",
            concat!(
                "let value = 1; value; (value); /** @type {number} */ (value); ",
                "value = 2; (0, value);"
            ),
            &["value"][..],
        ),
    ];
    for (file, text, names) in cases {
        for &name in names {
            for clear_source in [false, true] {
                let observe = |prepared: bool| {
                    with_program_state(&[(file, text)], &CompilerOptions::default(), |state| {
                        let source = identifiers(state, name)
                            .into_iter()
                            .find(|&node| {
                                state.parent_of(node).is_some_and(|parent| {
                                    state.kind_of(parent) == SyntaxKind::ExpressionStatement
                                })
                            })
                            .unwrap();
                        assert!(state.get_resolved_symbol(source).unwrap().is_some());
                        let mut q = query(state, source);
                        q.memo_key = state.flow_memo_key(&mut q);
                        assert!(q.has_identifier_root());
                        if !prepared {
                            q.identifier_root = IdentifierRoot::NONE;
                        }
                        if clear_source {
                            state.links.revert_node_resolved_symbol_late_bind(source);
                        }
                        let targets: Vec<_> = state.binder.source(0).arena.node_ids().collect();
                        let matches: Vec<_> = targets
                            .into_iter()
                            .map(|target| {
                                (
                                    state.kind_of(target),
                                    state.pos_of(target),
                                    state.is_matching_query_reference(&q, target).unwrap(),
                                )
                            })
                            .collect();
                        let declaration_kind = if name == "bound" {
                            SyntaxKind::BindingElement
                        } else {
                            SyntaxKind::VariableDeclaration
                        };
                        assert!(matches
                            .iter()
                            .any(|&(kind, _, matched)| kind == declaration_kind && matched));
                        (
                            matches,
                            state.diagnostics.to_vec(),
                            state.tables.len(),
                            state.binder.transient_symbol_count(),
                            state.signatures.len(),
                            state.instantiation_count,
                            state.total_instantiation_count,
                            state.diagnostics.attempts,
                        )
                    })
                };
                assert_eq!(
                    observe(false),
                    observe(true),
                    "{file} {name} cleared={clear_source}"
                );
            }
        }
    }
}

#[test]
fn prepared_identifier_matching_reads_replaced_symbols_and_unknowns_live() {
    with_program_state(
        &[(
            "a.ts",
            "let value = 1; let other = 2; value; other; missing;",
        )],
        &CompilerOptions::default(),
        |state| {
            let source = *identifiers(state, "value").last().unwrap();
            let other = *identifiers(state, "other").last().unwrap();
            assert!(state.get_resolved_symbol(source).unwrap().is_some());
            let replacement = state.get_resolved_symbol(other).unwrap().unwrap();
            let mut q = query(state, source);
            q.memo_key = state.flow_memo_key(&mut q);
            assert!(q.has_identifier_root());
            assert!(!state.is_matching_query_reference(&q, other).unwrap());
            state
                .links
                .set_node_resolved_symbol(state.speculation_depth, source, replacement);
            assert!(state.is_matching_reference(source, other).unwrap());
            assert!(state.is_matching_query_reference(&q, other).unwrap());

            let missing = *identifiers(state, "missing").last().unwrap();
            let unknown = state.unknown_symbol;
            state
                .links
                .set_node_resolved_symbol(state.speculation_depth, source, unknown);
            assert!(state.is_matching_reference(source, missing).unwrap());
            assert!(state.is_matching_query_reference(&q, missing).unwrap());
            q.memo_key = state.flow_memo_key(&mut q);
            assert!(q.memo_key.is_none());
            assert!(!q.has_identifier_root());
            assert!(state.is_matching_query_reference(&q, missing).unwrap());
        },
    );
}

#[test]
fn preparing_synthetic_and_property_queries_clears_identifier_shape() {
    with_program_state(
        &[("a.ts", "const obj = { value: 1 }; obj; obj.value;")],
        &CompilerOptions::default(),
        |state| {
            let source = *identifiers(state, "obj").last().unwrap();
            assert!(state.get_resolved_symbol(source).unwrap().is_some());
            let mut q = query(state, source);
            q.memo_key = state.flow_memo_key(&mut q);
            assert!(q.has_identifier_root());
            q.synthetic_props = Some(Vec::new());
            assert!(state.flow_memo_key(&mut q).is_none());
            assert!(!q.has_identifier_root());
            q.synthetic_props = None;
            q.memo_key = state.flow_memo_key(&mut q);
            assert!(q.has_identifier_root());
            q.reference = state
                .binder
                .source(0)
                .arena
                .node_ids()
                .find(|&node| state.kind_of(node) == SyntaxKind::PropertyAccessExpression)
                .unwrap();
            q.memo_key = state.flow_memo_key(&mut q);
            assert!(!q.has_identifier_root());
        },
    );
}

#[test]
fn prepared_query_keys_preserve_node_tags_and_slot_indices() {
    for file in [0, 1, u32::MAX as usize, usize::MAX] {
        for hash in [0, 1, u64::MAX as u128, 1 << 95, 1 << 127, u128::MAX] {
            let key = MemoKey::new(file, hash, Arc::from([]));
            let mut index = 0u32;
            for _ in 0..4096 {
                let flow = FlowId::new(index);
                let expected = hash_key(&(file, flow, hash));
                let actual = FlowMemo::node_key(flow, &key);
                assert_eq!(actual, expected, "file={file} flow={flow:?} hash={hash}");
                assert_eq!(FlowMemo::slot_index(actual), FlowMemo::slot_index(expected));
                index = index.wrapping_mul(1664525).wrapping_add(1013904223);
                if index == u32::MAX {
                    index -= 1;
                }
            }
            for index in [1, 63, 64, 4095, 4096, 1 << 31, u32::MAX - 1] {
                let flow = FlowId::new(index);
                assert_eq!(key.at_node(flow), hash_key(&(file, flow, hash)));
            }
        }
    }
}

fn node_tag_from_state(state: u64) -> u128 {
    #[cfg(target_pointer_width = "64")]
    {
        let k = 0xf135_7aea_2e62_a9c5u64;
        let factor = (0..5).fold(1u64, |value, _| value.wrapping_mul(k));
        let delta = 0xff51_afd7_ed55_8ccdu64
            .wrapping_sub(0x9e37_79b9_7f4a_7c15)
            .wrapping_mul(factor);
        u128::from(state.rotate_left(26))
            | (u128::from(state.wrapping_add(delta).rotate_left(26)) << 64)
    }
    #[cfg(target_pointer_width = "32")]
    {
        let k = 0x93d7_65ddu32;
        let factor = (0..7).fold(1u32, |value, _| value.wrapping_mul(k));
        let delta = 0xed55_8ccdu32
            .wrapping_sub(0x7f4a_7c15)
            .wrapping_mul(factor.wrapping_mul(k))
            .wrapping_add(
                0xff51_afd7u32
                    .wrapping_sub(0x9e37_79b9)
                    .wrapping_mul(factor),
            );
        let state = state as u32;
        u128::from(state.rotate_left(15))
            | (u128::from(state.wrapping_add(delta).rotate_left(15)) << 64)
    }
}

#[test]
fn finished_memo_storage_releases_answers_and_scratch_without_resetting_epochs() {
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&node| state.kind_of(node) == SyntaxKind::ThisKeyword)
            .unwrap();
        let q = query(state, reference);
        let key = MemoKey::new(0, 19, Arc::from([]));
        let flow = FlowId::new(1);
        let hit = MemoHit {
            ty: state.tables.intrinsics.string,
            height: 1,
            epoch: u32::MAX,
            flags: FLAG_TYPE_CACHE | FLAG_COUNT_RESET,
        };
        state.flow_memo.store(&q, flow, &key, hit);
        state.flow_memo.checkpoints.push(flow);
        state.flow_memo.key_buffer.extend_from_slice(b"reference");
        let epoch = state.flow_memo.type_cache_epoch;
        let serial = state.flow_memo.serial;
        assert!(state.flow_memo.lookup(flow, &key).is_some());
        assert!(state.flow_memo.memory_usage().1 >= 64 * 1024);
        state.flow_memo.release_finished_buffers();
        assert_eq!(state.flow_memo.memory_usage(), (0, 0));
        assert!(state.flow_memo.lookup(flow, &key).is_none());
        assert_eq!(state.flow_memo.type_cache_epoch, epoch);
        assert_eq!(state.flow_memo.serial, serial);
        #[cfg(feature = "flow-memo-shadow")]
        assert!(state.flow_memo.shadow_slots.is_empty());
    });
}

#[test]
fn compact_slots_reconstruct_the_original_seeded_node_tags() {
    for file in [0, 1, usize::MAX] {
        for hash in [0, 1, 1 << 95, 1 << 127, u128::MAX] {
            for index in [0, 1, 4095, 4096, 1 << 31, u32::MAX - 1] {
                let key = hash_key(&(file, FlowId::new(index), hash));
                assert_eq!(node_tag_from_state(node_key_state(key)), key);
            }
        }
    }
}

#[test]
fn compact_slot_indices_retain_all_omitted_identity_bits() {
    let mut state = 0x725f_4d38_3a62_0317u64;
    for _ in 0..64 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let residual = state & SLOT_IDENTITY_MASK;
        let mut occupied = [false; TABLE_SLOTS];
        for omitted in 0..TABLE_SLOTS {
            let key = node_tag_from_state(residual | ((omitted as u64) << SLOT_STATE_SHIFT));
            let index = FlowMemo::slot_index(key);
            assert!(!occupied[index]);
            occupied[index] = true;
            let hit = MemoHit {
                ty: TypeId::new(0),
                height: (omitted % FLOW_DEPTH_LIMIT as usize) as u16,
                epoch: u32::MAX,
                flags: FLAG_TYPE_CACHE
                    | if omitted & 1 != 0 {
                        FLAG_COUNT_RESET
                    } else {
                        0
                    },
            };
            let slot = Slot::new(key, hit);
            assert!(slot.matches_at_index(key));
            assert_eq!(slot.height(), hit.height);
            assert_eq!(slot.flags(), hit.flags);
        }
        assert!(occupied.into_iter().all(|present| present));
    }
    assert_eq!(std::mem::size_of::<Slot>(), 16);
    assert_eq!(std::mem::align_of::<Slot>(), 16);
}

#[test]
fn compact_slots_keep_full_types_epochs_and_cold_dependencies() {
    for state in [0, 1, usize::MAX as u64] {
        let key = node_tag_from_state(state);
        for ty in [TypeId::new(0), TypeId::new(1), TypeId::new(u32::MAX - 1)] {
            for epoch in [0, 1, u32::MAX] {
                for height in [0, 1, (FLOW_DEPTH_LIMIT - 1) as u16] {
                    for flags in [FLAG_TYPE_CACHE, FLAG_TYPE_CACHE | FLAG_COUNT_RESET] {
                        let hit = MemoHit {
                            ty,
                            height,
                            epoch,
                            flags,
                        };
                        let slot = Slot::new(key, hit);
                        assert!(slot.matches_at_index(key));
                        assert_eq!(slot.ty, Some(ty));
                        assert_eq!(slot.epoch, epoch);
                        assert_eq!(slot.height(), height);
                        assert_eq!(slot.flags(), flags);
                    }
                }
            }
        }
    }
    // A vacant partial tag can match, but its absent type never supplies an answer.
    let empty = Slot::default();
    assert!(empty.matches_at_index(node_tag_from_state(0)));
    assert!(empty.ty.is_none());
}

#[test]
fn compact_table_matches_original_tags_metadata_and_evictions() {
    fn value(hit: Option<MemoHit>) -> Option<(TypeId, u16, u32, u8)> {
        hit.map(|h| (h.ty, h.height, h.epoch, h.flags))
    }
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&node| state.kind_of(node) == SyntaxKind::ThisKeyword)
            .unwrap();
        let q = query(state, reference);
        let keys: Vec<_> = (0..8)
            .map(|i| {
                let hash = u128::MAX.wrapping_mul(i as u128 + 1).rotate_left(i * 9);
                (i as usize, MemoKey::new(i as usize, hash, Arc::from([])))
            })
            .collect();
        let mut original: Vec<Option<(u128, MemoHit, usize, FlowId)>> = vec![None; TABLE_SLOTS];
        let mut random = 0x5d8e_76ca_4217_0df3u64;
        let mut evictions = 0;
        for i in 0..40_000u32 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let key_index = (random as usize >> 16) & 7;
            let (file, key) = &keys[key_index];
            let flow = FlowId::new((random >> 32) as u32 % (TABLE_SLOTS as u32 * 4));
            let tag = hash_key(&(*file, flow, key.hash));
            let index = FlowMemo::slot_index(tag);
            let expected =
                original[index].and_then(|(stored, hit, _, _)| (stored == tag).then_some(hit));
            assert_eq!(value(state.flow_memo.lookup(flow, key)), value(expected));
            let previous = original[index];
            let hit = MemoHit {
                ty: TypeId::new(if i & 1 == 0 { 0 } else { u32::MAX - 1 }),
                height: (i % FLOW_DEPTH_LIMIT) as u16,
                epoch: if i & 3 == 0 { 0 } else { u32::MAX - i },
                flags: FLAG_TYPE_CACHE | if i & 1 == 0 { FLAG_COUNT_RESET } else { 0 },
            };
            state.flow_memo.store(&q, flow, key, hit);
            original[index] = Some((tag, hit, key_index, flow));
            assert_eq!(value(state.flow_memo.lookup(flow, key)), value(Some(hit)));
            if let Some((_, _, previous_key, previous_flow)) =
                previous.filter(|(previous_tag, ..)| *previous_tag != tag)
            {
                evictions += 1;
                assert!(state
                    .flow_memo
                    .lookup(previous_flow, &keys[previous_key].1)
                    .is_none());
            }
        }
        assert!(evictions > 10_000);
    });
}

#[test]
#[should_panic(expected = "flow frame order")]
fn call_local_frames_reject_out_of_order_completion() {
    let mut memo = FlowMemo::new();
    let parent = memo.begin(counters());
    let _child = memo.begin(counters());
    memo.end(parent, counters());
}

#[test]
fn call_local_frames_balance_and_restore_their_parent() {
    let mut memo = FlowMemo::new();
    let frame = memo.begin(counters());
    let inner_frame = memo.begin(counters());
    assert_eq!(memo.frame_depth(), 2);
    assert_eq!(memo.end(inner_frame, counters()).1, 0);
    assert_eq!(memo.end(frame, counters()).1, 1);
    assert_eq!(memo.frame_depth(), 0);
    let frame = memo.begin(counters());
    assert_eq!(memo.end(frame, counters()).1, 0);
}

#[test]
fn only_sources_older_than_a_frame_taint_its_answer() {
    let mut memo = FlowMemo::new();
    let frame = memo.begin(counters());
    let loop_source = memo.next_serial();
    let inner_frame = memo.begin(counters());
    memo.taint(loop_source);
    let (inner, _) = memo.end(inner_frame, counters());
    assert_eq!(inner.transient, loop_source);
    let (outer, _) = memo.end(frame, counters());
    assert_eq!(outer.transient, UNTAINTED);

    let frame = memo.begin(counters());
    memo.taint(memo.source_now());
    assert_eq!(memo.end(frame, counters()).0.transient, UNTAINTED);
}

#[test]
fn oldest_taints_and_flags_propagate_to_enclosing_frames() {
    let mut memo = FlowMemo::new();
    let oldest = memo.next_serial();
    let newer = memo.next_serial();
    let frame = memo.begin(counters());
    memo.taint(newer);
    let inner_frame = memo.begin(counters());
    memo.taint(oldest);
    memo.taint(newer);
    memo.taint_reference(newer);
    memo.add_flags(FLAG_TYPE_CACHE);
    let (inner, _) = memo.end(inner_frame, counters());
    let (outer, _) = memo.end(frame, counters());
    assert_eq!(inner, outer);
    assert_eq!(outer.transient, oldest);
    assert_eq!(outer.reference, newer);
    assert_eq!(outer.flags, FLAG_TYPE_CACHE);
}

#[test]
fn a_nested_walk_has_its_own_reference_floor_and_height() {
    let mut memo = FlowMemo::new();
    let frame = memo.begin(counters());
    memo.raise_height(4);
    let floor = memo.next_serial();
    let saved = memo.save_height();
    let inner_frame = memo.begin(counters());
    memo.taint_reference(floor);
    memo.raise_height(20);
    assert_eq!(memo.end(inner_frame, counters()).0.reference, floor);
    memo.restore_height(saved);
    let (outer, height) = memo.end(frame, counters());
    assert_eq!(outer.reference, UNTAINTED);
    assert_eq!(height, 4);
}

#[test]
fn transparent_frames_and_raise_height_do_not_add_a_flow_level() {
    let mut memo = FlowMemo::new();
    let frame = memo.begin(counters());
    let inner_frame = memo.begin(counters());
    memo.raise_height(8);
    memo.raise_height(3);
    memo.add_flags(FLAG_TYPE_CACHE);
    let (_, height, flags) = memo.end_transparent(inner_frame);
    assert_eq!((height, flags), (8, FLAG_TYPE_CACHE));
    assert_eq!(memo.end(frame, counters()).1, 8);

    let frame = memo.begin(counters());
    memo.raise_height(u16::MAX);
    memo.end(frame, counters());
    assert_eq!(memo.regs.height, u16::MAX);

    let frame = memo.begin(FlowCounters::default());
    assert_eq!(memo.end_transparent(frame).2, 0);
}

#[test]
fn checker_frames_notice_each_kind_of_new_identity() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let frame = state.flow_frame_begin();
        state.tables.get_number_literal_type(12345.0);
        assert_ne!(state.flow_frame_end(frame).0.flags & FLAG_EFFECTS, 0);
        let frame = state.flow_frame_begin();
        state.binder.create_symbol(
            tsc_types::SymbolFlags::PROPERTY,
            tsc_types::EscapedName::from_identifier_escaped_text("flowMemoTest"),
        );
        assert_ne!(state.flow_frame_end(frame).0.flags & FLAG_EFFECTS, 0);
        let frame = state.flow_frame_begin();
        state.clone_signature(state.unknown_signature);
        assert_ne!(state.flow_frame_end(frame).0.flags & FLAG_EFFECTS, 0);
        let frame = state.flow_frame_begin();
        // An interned type has no new identity on its second request.
        state.tables.get_number_literal_type(12345.0);
        assert_eq!(state.flow_frame_end(frame).0.flags & FLAG_EFFECTS, 0);
    });
}

#[test]
fn a_shared_answer_from_a_finished_loop_taints_every_enclosing_frame() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let frame = state.flow_frame_begin();
        let source = state.flow_memo.next_serial();
        state.flow_loop_stack.push(crate::flow::FlowLoopEntry {
            file: 0,
            flow: tsc_binder::flow::FlowId::new(0),
            key: crate::flow::FlowCacheKey::Root(crate::flow::FlowKeyPrefix::Fields([0; 4])),
            types: vec![state.tables.intrinsics.string],
            serial: source,
        });
        let inner_frame = state.flow_frame_begin();
        state.flow_memo_consume(source, UNTAINTED);
        assert_eq!(state.flow_frame_end(inner_frame).0.transient, source);
        state.flow_loop_stack.pop();
        let inner_frame = state.flow_frame_begin();
        state.flow_memo_consume(source, UNTAINTED);
        assert_eq!(state.flow_frame_end(inner_frame).0.transient, 0);
        assert_eq!(state.flow_frame_end(frame).0.transient, 0);
    });
}

#[test]
fn frame_flags_compare_instantiations_creations_and_count_resets() {
    for changed in [
        FlowCounters {
            total_instantiation_count: 1,
            ..counters()
        },
        FlowCounters {
            created: 1,
            ..counters()
        },
    ] {
        let mut memo = FlowMemo::new();
        let frame = memo.begin(counters());
        assert_eq!(memo.end(frame, changed).0.flags, FLAG_EFFECTS);
    }
    let mut memo = FlowMemo::new();
    let frame = memo.begin(FlowCounters {
        in_instantiation: true,
        ..counters()
    });
    assert_eq!(memo.end(frame, counters()).0.flags, FLAG_EFFECTS);
    let frame = memo.begin(counters());
    assert_eq!(
        memo.end(frame, FlowCounters::default()).0.flags,
        FLAG_COUNT_RESET
    );
    let frame = memo.begin(FlowCounters::default());
    assert_eq!(
        memo.end(frame, FlowCounters::default()).0.flags,
        FLAG_COUNT_RESET
    );
}

#[test]
fn serial_exhaustion_never_wraps_or_leaves_a_pure_frame() {
    let mut memo = FlowMemo::new();
    let frame = memo.begin(counters());
    memo.serial = UNTAINTED - 2;
    assert_eq!(memo.next_serial(), UNTAINTED - 2);
    let inner_frame = memo.begin(counters());
    assert_eq!(memo.next_serial(), UNTAINTED - 1);
    assert_eq!(memo.source_now(), UNTAINTED - 2);
    assert_eq!(memo.end(inner_frame, counters()).0.transient, 0);
    assert_eq!(memo.end(frame, counters()).0.transient, 0);
    let frame = memo.begin(counters());
    assert_eq!(memo.end(frame, counters()).0.transient, 0);
}

#[test]
fn resolution_cycles_and_shared_answers_keep_their_source_lifetime() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let frame = state.flow_frame_begin();
        let target = ResolutionTarget::Type(state.tables.intrinsics.string);
        let property = TypeSystemPropertyName::IMMEDIATE_BASE_CONSTRAINT;
        assert!(state.push_type_resolution(target, property));
        let source = state.resolution_serials[0];
        let inner_frame = state.flow_frame_begin();
        assert!(!state.push_type_resolution(target, property));
        assert_eq!(state.flow_frame_end(inner_frame).0.transient, source);
        let inner_frame = state.flow_frame_begin();
        state.flow_memo_consume(source, UNTAINTED);
        assert_eq!(state.flow_frame_end(inner_frame).0.transient, source);
        assert!(!state.pop_type_resolution());
        let inner_frame = state.flow_frame_begin();
        state.flow_memo_consume(source, UNTAINTED);
        assert_eq!(state.flow_frame_end(inner_frame).0.transient, 0);
        assert_eq!(state.flow_frame_end(frame).0.transient, 0);
        assert_eq!(state.flow_memo.frame_depth(), 0);
    });
}

#[test]
fn serials_follow_the_live_resolution_prefix_without_a_transaction_hook() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let target = ResolutionTarget::Type(state.tables.intrinsics.string);
        let property = TypeSystemPropertyName::IMMEDIATE_BASE_CONSTRAINT;
        assert!(state.push_type_resolution(target, property));
        let old = state.resolution_serials[0];
        // The existing speculation boundary restores these stacks alone.
        state.resolution_targets.clear();
        state.resolution_property_names.clear();
        state.resolution_results.clear();
        state.flow_memo.next_serial();
        assert!(state.push_type_resolution(target, property));
        assert_eq!(state.resolution_serials.len(), 1);
        assert!(state.resolution_serials[0] > old);
        assert!(state.pop_type_resolution());
        assert!(state.resolution_serials.is_empty());
    });
}

#[test]
fn cache_epochs_are_scoped_with_the_saved_cache() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let node = state.binder.source(0).root;
        state.flow_type_cache = Some(FxHashMap::default());
        state
            .flow_type_cache
            .as_mut()
            .unwrap()
            .insert(node, state.tables.intrinsics.string);
        let original = state.flow_memo.type_cache_epoch;
        let saved = state.take_flow_type_cache();
        let outer = state.flow_memo.type_cache_epoch;
        assert_ne!(outer, original);
        assert!(state.flow_type_cache.is_none());
        let nested = state.take_flow_type_cache();
        assert_ne!(state.flow_memo.type_cache_epoch, outer);
        state.restore_flow_type_cache(nested);
        assert_eq!(state.flow_memo.type_cache_epoch, outer);
        state.restore_flow_type_cache(saved);
        assert_eq!(state.flow_memo.type_cache_epoch, original);
        assert_eq!(
            state.flow_type_cache.as_ref().unwrap()[&node],
            state.tables.intrinsics.string
        );
    });
}

#[test]
fn checker_run_leaves_no_open_frame() {
    let text = r#"
        function f(x: string | number, b: boolean) {
            const isString = typeof x === "string";
            while (b) {
                if (isString) { x = "s"; } else { x = 1; }
                try { if (b) continue; return x; }
                finally { b = false; }
            }
            return x;
        }
        function generic<T extends string | undefined>(x: T) {
            if (x) { const s: string = x; return s; }
        }
    "#;
    with_program_state(&[("a.ts", text)], &CompilerOptions::default(), |state| {
        state.check_source_file(0);
        assert!(state.flow_invocation_count > 0);
        assert!(state.flow_memo.source_now() > 0);
        assert_eq!(state.flow_memo.frame_depth(), 0);
        assert!(state.shared_flow.is_empty());
        assert!(state.flow_loop_stack.is_empty());
        assert!(state.reduce_label_overrides().is_empty());
        assert!(state.resolution_targets.is_empty());
        assert!(state.flow_memo.checkpoints.is_empty());
        assert!(state.flow_memo.shadow_hits.is_empty());
    });
}

#[test]
fn expression_cache_absence_misses_and_hits_all_record_a_dependency() {
    with_program_state(
        &[("a.ts", "declare let x: string | number; x;")],
        &CompilerOptions::default(),
        |state| {
            let node = *identifiers(state, "x").last().unwrap();
            assert!(state.get_quick_type_of_expression(node).unwrap().is_none());
            state.flow_type_cache = None;
            let frame = state.flow_frame_begin();
            let ty = state.get_type_of_expression(node).unwrap();
            let (taint, _) = state.flow_frame_end(frame);
            assert_ne!(taint.flags & FLAG_TYPE_CACHE, 0);
            assert!(taint.epoch_bound);

            state.flow_type_cache = Some(FxHashMap::default());
            let frame = state.flow_frame_begin();
            assert_eq!(state.get_type_of_expression(node).unwrap(), ty);
            let (taint, _) = state.flow_frame_end(frame);
            assert_ne!(taint.flags & FLAG_TYPE_CACHE, 0);
            assert!(taint.epoch_bound);

            state.flow_type_cache = Some(FxHashMap::from_iter([(node, ty)]));
            let frame = state.flow_frame_begin();
            assert_eq!(state.get_type_of_expression(node).unwrap(), ty);
            let (taint, _) = state.flow_frame_end(frame);
            assert_ne!(taint.flags & FLAG_TYPE_CACHE, 0);
            assert!(taint.epoch_bound);
        },
    );
}

#[test]
fn only_cache_independent_answers_survive_a_scoped_cache_reset() {
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&node| state.kind_of(node) == SyntaxKind::ThisKeyword)
            .unwrap();
        let mut q = query(state, reference);
        q.flow_depth = 1;
        let key = state.flow_memo_key(&mut q).unwrap();
        for (flow, flags) in [(FlowId::new(10), 0), (FlowId::new(20), FLAG_TYPE_CACHE)] {
            let memo = FrameMemo {
                reused_entry: false,
                key: key.clone(),
                checkpoints: 0,
                shadow: 0,
                shared_start: 0,
            };
            state.flow_memo_finish(
                &q,
                memo,
                flow,
                flow,
                &Ok(FlowType::Type(state.tables.intrinsics.string)),
                FrameTaint {
                    flags,
                    epoch_bound: flags & FLAG_TYPE_CACHE != 0,
                    ..pure()
                },
                2,
                5,
                None,
                false,
            );
        }
        let independent = state.flow_memo.lookup(FlowId::new(10), &key).unwrap();
        let dependent = state.flow_memo.lookup(FlowId::new(20), &key).unwrap();
        assert!(state.flow_memo_consult_ok(&q, independent));
        assert!(state.flow_memo_consult_ok(&q, dependent));

        // A second answer composed entirely of independent children can
        // cross epochs, but must account for the extra flow level.
        let flow = FlowId::new(30);
        let outer = state.flow_frame_begin();
        let inner = state.flow_frame_begin();
        state.flow_memo.replay(independent);
        state.flow_frame_end(inner);
        let (taint, height) = state.flow_frame_end(outer);
        assert_eq!(height, independent.height + 1);
        assert_ne!(taint.flags & FLAG_TYPE_CACHE, 0);
        state.flow_memo_finish(
            &q,
            FrameMemo {
                reused_entry: false,
                key: key.clone(),
                checkpoints: 0,
                shadow: 0,
                shared_start: 0,
            },
            flow,
            flow,
            &Ok(FlowType::Type(independent.ty)),
            taint,
            height,
            2,
            None,
            false,
        );
        let composed = state.flow_memo.lookup(flow, &key).unwrap();
        assert_eq!(composed.epoch, 0);
        assert_eq!(composed.height, height);
        let saved = state.take_flow_type_cache();
        q.flow_depth = FLOW_DEPTH_LIMIT - u32::from(composed.height);
        assert!(state.flow_memo_consult_ok(&q, composed));
        q.flow_depth += 1;
        assert!(!state.flow_memo_consult_ok(&q, composed));
        q.flow_depth = 1;
        assert!(state.flow_memo_consult_ok(&q, independent));
        assert!(!state.flow_memo_consult_ok(&q, dependent));
        state.restore_flow_type_cache(saved);
        assert!(state.flow_memo_consult_ok(&q, dependent));
    });
}

#[test]
fn nested_replays_compose_without_losing_dependencies() {
    let mut memo = FlowMemo::new();
    let hit = MemoHit {
        ty: TypeId::new(1),
        height: 2,
        epoch: 0,
        flags: FLAG_TYPE_CACHE | FLAG_COUNT_RESET,
    };
    for bound in [false, true] {
        for earlier in [false, true] {
            let outer = memo.begin(counters());
            if earlier {
                memo.add_flags(FLAG_TYPE_CACHE);
            }
            let inner = memo.begin(counters());
            memo.replay(hit);
            memo.replay(MemoHit {
                epoch: if bound { 9 } else { 0 },
                ..hit
            });
            memo.replay(hit);
            let (taint, height, flags) = memo.end_transparent(inner);
            assert_eq!(height, hit.height);
            assert_eq!(taint.epoch_bound, bound);
            assert_eq!(flags, hit.flags);
            assert_eq!(taint.flags, flags);
            let (taint, _) = memo.end(outer, counters());
            assert_eq!(taint.epoch_bound, bound || earlier);
            assert_eq!(taint.flags, hit.flags);
            // A shared-flow consumer sees the full conservative dependency.
            let reader = memo.begin(counters());
            memo.add_flags(taint.flags);
            assert!(memo.end(reader, counters()).0.epoch_bound);
        }
    }
}

#[test]
fn a_replayed_entry_keeps_its_epoch_and_still_taints_its_caller() {
    let text = "function f(p: string) { return p; }";
    with_program_state(&[("a.ts", text)], &CompilerOptions::default(), |state| {
        let reference = *identifiers(state, "p").last().unwrap();
        state.get_resolved_symbol(reference).unwrap();
        let flow = state.flow_node_of(reference).unwrap();
        let mut q = query(state, reference);
        let key = state.flow_memo_key(&mut q).unwrap();
        q.memo_key = Some(key.clone());
        // A memo slot can also be filled as the final node of a longer
        // walk. Its conservative height makes a fresh store possible.
        let hit = MemoHit {
            ty: state.tables.intrinsics.string,
            height: 1,
            epoch: 0,
            flags: FLAG_TYPE_CACHE | FLAG_COUNT_RESET,
        };
        state.flow_memo.store(&q, flow, &key, hit);
        let stores = state.flow_memo.stats.stores;
        let hits = state.flow_memo.stats.hits;
        for _ in 0..2 {
            let saved = state.take_flow_type_cache();
            let checkpoint = state.shared_flow.begin_query();
            let frame = state.flow_frame_begin();
            assert_eq!(
                state.get_type_at_flow_node(&mut q, flow).unwrap(),
                FlowType::Type(hit.ty)
            );
            let (taint, _) = state.flow_frame_end(frame);
            if !cfg!(feature = "flow-memo-shadow") {
                assert_ne!(taint.flags & FLAG_TYPE_CACHE, 0);
                assert!(!taint.epoch_bound);
            }
            state.shared_flow.restore(checkpoint);
            state.restore_flow_type_cache(saved);
            assert_eq!(state.flow_memo.lookup(flow, &key).unwrap().epoch, 0);
            assert_eq!(state.flow_memo.stats.stores, stores);
        }
        assert_eq!(state.flow_memo.stats.hits, hits + 2);
        assert_eq!(state.flow_memo.stats.disagreements, 0);
    });
}

#[test]
fn packed_keys_reserve_a_distinct_domain_without_restricting_initial_type_ids() {
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&n| state.kind_of(n) == SyntaxKind::ThisKeyword)
            .unwrap();
        let mut q = query(state, reference);
        q.initial_type = TypeId::new(1 << 31);
        let packed = state.flow_memo_key(&mut q).unwrap();
        assert_eq!(packed.hash >> 96, 0, "zero root denotes this");
        assert_eq!(packed.hash & (1 << 95), 0);
        assert_eq!((packed.hash >> 32) as u32, q.initial_type.index());
        q.declared_type = TypeId::new(1 << 31);
        let hashed = state.flow_memo_key(&mut q).unwrap();
        assert_ne!(hashed.hash & (1 << 95), 0);
        assert_ne!(packed.hash, hashed.hash);
    });
}

#[test]
fn structural_keys_use_cached_symbols_types_and_container_without_resolving() {
    with_program_state(
        &[("a.ts", "let x = 1; x; x; { let x = 2; x; }")],
        &CompilerOptions::default(),
        |state| {
            let refs = identifiers(state, "x");
            let mut q = query(state, refs[1]);
            let created = state.flow_frame_counters().created;
            assert!(state.flow_memo_key(&mut q).is_none());
            assert_eq!(state.flow_frame_counters().created, created);
            assert!(state
                .links
                .node(refs[1])
                .resolved_symbol
                .resolved()
                .is_none());
            for &node in &refs {
                state.get_resolved_symbol(node).unwrap();
            }
            let key = state.flow_memo_key(&mut q).unwrap();
            q.reference = refs[2];
            assert_eq!(key.full, state.flow_memo_key(&mut q).unwrap().full);
            assert_eq!(key.hash, state.flow_memo_key(&mut q).unwrap().hash);
            q.reference = *refs.last().unwrap();
            assert_ne!(key.full, state.flow_memo_key(&mut q).unwrap().full);
            q.reference = refs[1];
            q.declared_type = state.tables.intrinsics.number;
            assert_ne!(key.hash, state.flow_memo_key(&mut q).unwrap().hash);
            q.declared_type = state.tables.intrinsics.string;
            q.initial_type = state.tables.intrinsics.number;
            assert_ne!(key.hash, state.flow_memo_key(&mut q).unwrap().hash);
            q.initial_type = state.tables.intrinsics.string;
            q.flow_container = Some(state.binder.source(0).root);
            assert_ne!(key.hash, state.flow_memo_key(&mut q).unwrap().hash);
            q.synthetic_props = Some(Vec::new());
            assert!(state.flow_memo_key(&mut q).is_none());
            q.synthetic_props = None;
            q.synthetic_this_root = true;
            assert!(state.flow_memo_key(&mut q).is_none());
        },
    );
}

#[test]
fn structural_key_buffer_is_reused_after_success_and_rejection() {
    with_program_state(
        &[("a.ts", "let x = 1; x; x;")],
        &CompilerOptions::default(),
        |state| {
            let refs = identifiers(state, "x");
            for &node in &refs {
                state.get_resolved_symbol(node).unwrap();
            }
            let mut q = query(state, refs[1]);
            let key = state.flow_memo_key(&mut q).unwrap();
            let allocation = state.flow_memo.key_buffer.as_ptr();
            let capacity = state.flow_memo.key_buffer.capacity();
            q.reference = state.binder.source(0).root;
            assert!(state.flow_memo_key(&mut q).is_none());
            assert_eq!(state.flow_memo.key_buffer.as_ptr(), allocation);
            assert_eq!(state.flow_memo.key_buffer.capacity(), capacity);
            q.reference = refs[2];
            let repeated = state.flow_memo_key(&mut q).unwrap();
            assert_eq!(repeated.full, key.full);
            assert_eq!(repeated.hash, key.hash);
            assert_eq!(state.flow_memo.key_buffer.as_ptr(), allocation);
            assert_eq!(state.flow_memo.key_buffer.capacity(), capacity);
        },
    );
}

#[test]
fn property_this_and_optional_chain_key_shapes() {
    let text =
        "declare let o: { p: { q: number } }; o.p.q; o.p.q; o.p.r; o?.p; o['p']; (o).p; this; this;";
    with_program_state(&[("a.ts", text)], &CompilerOptions::default(), |state| {
        for node in identifiers(state, "o") {
            state.get_resolved_symbol(node).unwrap();
        }
        let nodes: Vec<_> = state.binder.source(0).arena.node_ids().collect();
        let properties: Vec<_> = nodes
            .iter()
            .copied()
            .filter(|&node| {
                matches!(state.data_of(node), NodeData::PropertyAccessExpression(data)
                if state.escaped_text_of(data.name) == Some("q"))
            })
            .collect();
        let mut q = query(state, properties[0]);
        let key = state.flow_memo_key(&mut q).unwrap();
        let mut q2 = query(state, properties[1]);
        assert_eq!(key.full, state.flow_memo_key(&mut q2).unwrap().full);
        let p = tsc_types::EscapedName::from_identifier_escaped_text("p");
        assert_eq!(key.full[5], b'P');
        assert_eq!(&key.full[6..10], &p.index().to_le_bytes());
        let sibling = nodes
            .iter()
            .copied()
            .find(|&node| {
                matches!(state.data_of(node), NodeData::PropertyAccessExpression(data)
                if state.escaped_text_of(data.name) == Some("r"))
            })
            .unwrap();
        let mut other = query(state, sibling);
        let sibling_key = state.flow_memo_key(&mut other).unwrap();
        assert_ne!(key.full, sibling_key.full);
        assert_ne!(key.hash, sibling_key.hash);
        for node in nodes.iter().copied().filter(|&node| {
            state.kind_of(node) == SyntaxKind::ElementAccessExpression
                || state.binder.flags_of(node).intersects(NodeFlags::OPTIONAL_CHAIN)
                || matches!(state.data_of(node), NodeData::PropertyAccessExpression(data)
                    if data.expression.is_some_and(|e| state.kind_of(e) == SyntaxKind::ParenthesizedExpression))
        }).collect::<Vec<_>>() {
            let mut q = query(state, node);
            assert!(state.flow_memo_key(&mut q).is_none());
        }
        let this: Vec<_> = nodes
            .into_iter()
            .filter(|&node| state.kind_of(node) == SyntaxKind::ThisKeyword)
            .collect();
        let mut q = query(state, this[0]);
        let mut q2 = query(state, this[1]);
        assert_eq!(
            state.flow_memo_key(&mut q).unwrap().full,
            state.flow_memo_key(&mut q2).unwrap().full
        );
        assert_ne!(key.hash, state.flow_memo_key(&mut q).unwrap().hash);
    });
}

#[test]
fn every_store_guard_and_count_reset_epoch_metadata() {
    let ty = FlowType::Type(TypeId::new(7));
    assert!(can_store(pure(), ty, 1, 1, false));
    for taint in [
        FrameTaint {
            transient: 0,
            ..pure()
        },
        FrameTaint {
            transient: 42,
            ..pure()
        },
        FrameTaint {
            reference: 0,
            ..pure()
        },
        FrameTaint {
            reference: 42,
            ..pure()
        },
        FrameTaint {
            flags: FLAG_EFFECTS,
            ..pure()
        },
    ] {
        assert!(!can_store(taint, ty, 1, 4, false), "{taint:?}");
    }
    // tsrs conditions 3/5 retain these flags and guard consultation, rather
    // than discarding all count-reset or expression-cache dependent results.
    for flags in [
        FLAG_COUNT_RESET,
        FLAG_TYPE_CACHE,
        FLAG_COUNT_RESET | FLAG_TYPE_CACHE,
    ] {
        assert!(can_store(FrameTaint { flags, ..pure() }, ty, 1, 4, false));
    }
    assert!(!can_store(
        pure(),
        FlowType::Incomplete(TypeId::new(7)),
        1,
        4,
        false
    ));
    assert!(!can_store(pure(), ty, 1, 4, true));
    assert!(!can_store(pure(), ty, 2000, 4, false));
    assert!(!can_store(pure(), ty, 0, 3, false));
    assert!(can_store(pure(), ty, 0, 4, false));
}

#[test]
fn existing_shared_effects_block_replacement_without_creating_new_identities() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let mut q = query(state, state.binder.source(0).root);
        q.flow_depth = 1;
        let hit = MemoHit {
            ty: state.tables.intrinsics.string,
            height: 4,
            epoch: 0,
            flags: FLAG_COUNT_RESET | FLAG_TYPE_CACHE,
        };
        assert!(state.flow_memo_consult_ok(&q, hit));
        let created = state.flow_frame_counters().created;
        state.record_shared_flow(
            &mut q,
            SharedFlow {
                flow: FlowId::new(1),
                flow_type: FlowType::Type(hit.ty),
                transient: UNTAINTED,
                reference: UNTAINTED,
                height: 2,
                flags: FLAG_EFFECTS | FLAG_COUNT_RESET,
            },
        );
        assert_eq!(state.flow_frame_counters().created, created);
        assert!(!state.flow_memo_consult_ok(&q, hit));
        let frame = state.flow_frame_begin();
        let cached = state.shared_flow[0];
        state.flow_memo_consume(cached.transient, cached.reference);
        state.flow_memo.add_flags(cached.flags);
        let (taint, _) = state.flow_frame_end(frame);
        assert_ne!(taint.flags & FLAG_EFFECTS, 0);
    });
}

#[test]
fn shared_safety_summary_tracks_every_suffix_and_repeated_nested_restore() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let pure = SharedFlow {
            flow: FlowId::new(1),
            flow_type: FlowType::Type(state.tables.intrinsics.string),
            transient: UNTAINTED,
            reference: UNTAINTED,
            height: 1,
            flags: FLAG_TYPE_CACHE | FLAG_COUNT_RESET,
        };
        let mut records = SharedFlowState::default();
        let mut impure = 0;
        records.record(
            SharedFlow {
                reference: 3,
                ..pure
            },
            &mut impure,
        );
        let outer = records.checkpoint();
        assert!(!records.replay_safe(0));
        assert!(records.replay_safe(1));
        for _ in 0..2 {
            records.record(pure, &mut impure);
            let inner = records.checkpoint();
            for added in [
                pure,
                SharedFlow {
                    transient: 9,
                    ..pure
                },
                pure,
                SharedFlow {
                    flow_type: FlowType::Incomplete(pure.flow_type.get_type()),
                    ..pure
                },
                SharedFlow {
                    flags: FLAG_EFFECTS,
                    ..pure
                },
                pure,
            ] {
                records.record(added, &mut impure);
                for start in 0..=records.len() {
                    assert_eq!(
                        records.replay_safe(start),
                        shared_replay_safe(&records[start..])
                    );
                }
            }
            records.restore(inner);
            assert_eq!(records.checkpoint(), inner);
            assert!(!records.replay_safe(0));
            assert!(records.replay_safe(1));
            records.record(pure, &mut impure);
            assert!(records.replay_safe(1));
            records.restore(outer);
            assert_eq!(records.checkpoint(), outer);
        }
        assert_eq!(impure, 7);
        records.restore(Default::default());
        assert!(records.is_empty());
        assert!(records.replay_safe(0));
    });
}

#[test]
fn shared_reference_dependencies_and_incomplete_results_block_replacement() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let mut q = query(state, state.binder.source(0).root);
        q.flow_depth = 1;
        let hit = MemoHit {
            ty: state.tables.intrinsics.string,
            height: 1,
            epoch: 0,
            flags: 0,
        };
        for (reference, flow_type, allowed) in [
            (UNTAINTED, FlowType::Type(hit.ty), true),
            (1, FlowType::Type(hit.ty), false),
            (UNTAINTED, FlowType::Incomplete(hit.ty), false),
        ] {
            q.impure_shared = 0;
            state.shared_flow.restore(Default::default());
            state.record_shared_flow(
                &mut q,
                SharedFlow {
                    flow: FlowId::new(1),
                    flow_type,
                    transient: UNTAINTED,
                    reference,
                    height: 1,
                    flags: 0,
                },
            );
            assert_eq!(state.flow_memo_consult_ok(&q, hit), allowed);
        }
    });
}

#[test]
fn consultation_guards_live_context_and_depth() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let mut q = query(state, state.binder.source(0).root);
        q.flow_depth = 1;
        let mut hit = MemoHit {
            ty: state.tables.intrinsics.string,
            height: 4,
            epoch: 0,
            flags: 0,
        };
        assert!(state.flow_memo_consult_ok(&q, hit));
        q.memo_faithful = true;
        assert!(!state.flow_memo_consult_ok(&q, hit));
        q.memo_faithful = false;
        q.impure_shared = 1;
        assert!(!state.flow_memo_consult_ok(&q, hit));
        q.impure_shared = 0;
        q.flow_depth = 1997;
        assert!(!state.flow_memo_consult_ok(&q, hit));
        q.flow_depth = 1996;
        assert!(state.flow_memo_consult_ok(&q, hit));
        q.flow_depth = 1;
        hit.epoch = state.flow_memo.next_serial();
        assert!(!state.flow_memo_consult_ok(&q, hit));
        state.flow_memo.type_cache_epoch = hit.epoch;
        assert!(state.flow_memo_consult_ok(&q, hit));
        hit.flags = FLAG_COUNT_RESET;
        state.instantiation_count = 1;
        assert!(!state.flow_memo_consult_ok(&q, hit));
        state.instantiation_count = 0;
        assert!(state.flow_memo_consult_ok(&q, hit));
        state.flow_loop_stack.push(crate::flow::FlowLoopEntry {
            file: 0,
            flow: FlowId::new(0),
            key: crate::flow::FlowCacheKey::Root(crate::flow::FlowKeyPrefix::Fields([0; 4])),
            types: Vec::new(),
            serial: 1,
        });
        assert!(!state.flow_memo_consult_ok(&q, hit));
        state.flow_loop_stack.clear();
        state
            .active_type_mappers
            .push(crate::instantiate::MapperId::new(0));
        assert!(!state.flow_memo_consult_ok(&q, hit));
        state.active_type_mappers.clear();
        state.flow_analysis_disabled = true;
        assert!(!state.flow_memo_consult_ok(&q, hit));
        state.flow_analysis_disabled = false;
        state.replace_reduce_label((0, FlowId::new(0)), Some(FlowId::new(0)));
        assert!(!state.flow_memo_consult_ok(&q, hit));
        state.replace_reduce_label((0, FlowId::new(0)), None);
        state.flow_memo.serial = UNTAINTED - 1;
        assert!(!state.flow_memo_consult_ok(&q, hit));
    });
}

#[test]
fn table_is_bounded_and_flow_ids_are_file_local() {
    with_program_state(
        &[("a.ts", "this;"), ("b.ts", "this;")],
        &CompilerOptions::default(),
        |state| {
            let reference = state
                .binder
                .source(0)
                .arena
                .node_ids()
                .find(|&n| state.kind_of(n) == SyntaxKind::ThisKeyword)
                .unwrap();
            let mut q = query(state, reference);
            let key = state.flow_memo_key(&mut q).unwrap();
            let other_reference = state
                .binder
                .source(1)
                .arena
                .node_ids()
                .find(|&node| state.kind_of(node) == SyntaxKind::ThisKeyword)
                .unwrap();
            let mut other_query = query(state, other_reference);
            let other_key = state.flow_memo_key(&mut other_query).unwrap();
            assert_eq!(key.hash, other_key.hash);
            let hit = MemoHit {
                ty: state.tables.intrinsics.string,
                height: 4,
                epoch: 0,
                flags: FLAG_TYPE_CACHE,
            };
            assert!(state.flow_memo.lookup(FlowId::new(7), &key).is_none());
            state.flow_memo.store(&q, FlowId::new(7), &key, hit);
            assert_eq!(
                state.flow_memo.lookup(FlowId::new(7), &key).unwrap().ty,
                hit.ty
            );
            assert!(state.flow_memo.lookup(FlowId::new(7), &other_key).is_none());
            for index in 0..TABLE_SLOTS as u32 * 4 {
                state.flow_memo.store(&q, FlowId::new(index), &key, hit);
            }
            assert_eq!(state.flow_memo.slots.len(), TABLE_SLOTS);
            assert!(state.flow_memo.stats.occupied <= TABLE_SLOTS);
            assert_eq!(std::mem::size_of::<Slot>() * TABLE_SLOTS, 64 * 1024);
        },
    );
}

#[test]
fn checkpoints_are_node_based_and_nested_frames_do_not_steal_them() {
    assert_eq!(memo_shared_node(false, Some(FlowId::new(1))), None);
    assert_eq!(
        memo_shared_node(true, Some(FlowId::new(1))),
        Some(FlowId::new(1))
    );
    let chosen: Vec<_> = (0..1024)
        .filter(|&n| is_checkpoint(0, FlowId::new(n)))
        .collect();
    assert!(
        (192..=320).contains(&chosen.len()),
        "{} checkpoints",
        chosen.len()
    );
    assert!(chosen.iter().any(|&n| !is_checkpoint(1, FlowId::new(n))));
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&n| state.kind_of(n) == SyntaxKind::ThisKeyword)
            .unwrap();
        let mut q = query(state, reference);
        let key = state.flow_memo_key(&mut q).unwrap();
        state.flow_memo.checkpoints.push(FlowId::new(1));
        let memo = FrameMemo {
            reused_entry: false,
            key: key.clone(),
            checkpoints: 1,
            shadow: 0,
            shared_start: 0,
        };
        state.flow_memo.checkpoints.push(FlowId::new(2));
        let nested = FrameMemo {
            reused_entry: false,
            key: key.clone(),
            checkpoints: 2,
            shadow: 0,
            shared_start: 0,
        };
        state.flow_memo.checkpoints.push(FlowId::new(3));
        let result = Ok(FlowType::Type(state.tables.intrinsics.string));
        state.flow_memo_finish(
            &q,
            nested,
            FlowId::new(4),
            FlowId::new(5),
            &result,
            pure(),
            2,
            5,
            None,
            false,
        );
        assert_eq!(
            state.flow_memo.checkpoints,
            [FlowId::new(1), FlowId::new(2)]
        );
        for flow in [3, 4, 5] {
            assert!(state.flow_memo.lookup(FlowId::new(flow), &key).is_some());
        }
        // A frame that never consulted the expression cache survives a
        // scoped reset. Replacement still propagates the conservative flag.
        let cold = state.flow_memo.lookup(FlowId::new(4), &key).unwrap();
        assert_eq!(cold.epoch, 0);
        assert_ne!(cold.flags & FLAG_TYPE_CACHE, 0);
        state.flow_memo_finish(
            &q,
            memo,
            FlowId::new(6),
            FlowId::new(7),
            &result,
            pure(),
            3,
            6,
            None,
            false,
        );
        assert_eq!(state.flow_memo.checkpoints, [FlowId::new(1)]);
        assert!(state.flow_memo.lookup(FlowId::new(2), &key).is_some());
        assert_eq!(
            state.flow_memo.lookup(FlowId::new(3), &key).unwrap().height,
            2
        );
        let memo = FrameMemo {
            reused_entry: false,
            key: key.clone(),
            checkpoints: 1,
            shadow: 0,
            shared_start: 0,
        };
        state.flow_memo.checkpoints.push(FlowId::new(8));
        state.flow_memo_finish(
            &q,
            memo,
            FlowId::new(9),
            FlowId::new(10),
            &result,
            FrameTaint {
                transient: 0,
                ..pure()
            },
            3,
            6,
            None,
            false,
        );
        assert_eq!(state.flow_memo.checkpoints.len(), 1);
        assert!(state.flow_memo.lookup(FlowId::new(8), &key).is_none());
        state.flow_memo.checkpoints.clear();
    });
}

#[test]
fn shared_cache_returns_settle_shadow_hits_without_filling_the_memo() {
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&n| state.kind_of(n) == SyntaxKind::ThisKeyword)
            .unwrap();
        let mut q = query(state, reference);
        let key = state.flow_memo_key(&mut q).unwrap();
        let hit = MemoHit {
            ty: state.tables.intrinsics.string,
            height: 4,
            epoch: 0,
            flags: FLAG_TYPE_CACHE,
        };
        state.flow_memo.store(&q, FlowId::new(9), &key, hit);
        let stores = state.flow_memo.stats.stores;
        let memo = FrameMemo {
            reused_entry: false,
            key: key.clone(),
            checkpoints: 0,
            shadow: 0,
            shared_start: 0,
        };
        state.flow_memo.checkpoints.push(FlowId::new(2));
        state.flow_memo.shadow_hits.push(ShadowHit {
            flow: FlowId::new(1),
            hit,
            origin: ShadowOrigin {
                key: key.full.clone(),
                file: 0,
                flow: FlowId::new(1),
                reference,
            },
            before: pure(),
            height_before: 0,
            created_before: (0, 0, 0),
            shared_start: 0,
            shared_hash: shared_hash(&[]),
            ends_iteration: false,
            shared_node: None,
        });
        state.flow_memo_finish(
            &q,
            memo,
            FlowId::new(3),
            FlowId::new(4),
            &Ok(FlowType::Type(hit.ty)),
            pure(),
            3,
            10,
            None,
            true,
        );
        assert_eq!(state.flow_memo.stats.stores, stores);
        assert_eq!(state.flow_memo.stats.disagreements, 0);
        assert!(state.flow_memo.checkpoints.is_empty());
        assert!(state.flow_memo.shadow_hits.is_empty());
        assert!(state.flow_memo.lookup(FlowId::new(2), &key).is_none());
    });
}

#[test]
fn shared_effects_and_inline_reduce_contexts_block_stores() {
    let shared = SharedFlow {
        flow: FlowId::new(1),
        flow_type: FlowType::Type(TypeId::new(7)),
        transient: UNTAINTED,
        reference: UNTAINTED,
        height: 2,
        flags: 0,
    };
    assert!(shared_replay_safe(&[shared]));
    for entry in [
        SharedFlow {
            transient: 1,
            ..shared
        },
        SharedFlow {
            reference: 1,
            ..shared
        },
        SharedFlow {
            flags: FLAG_EFFECTS,
            ..shared
        },
        SharedFlow {
            flow_type: FlowType::Incomplete(TypeId::new(7)),
            ..shared
        },
    ] {
        assert!(!shared_replay_safe(&[entry]));
    }
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&n| state.kind_of(n) == SyntaxKind::ThisKeyword)
            .unwrap();
        let mut q = query(state, reference);
        q.memo_key = state.flow_memo_key(&mut q);
        assert!(state.flow_frame_memo(&q).is_some());
        state.inline_level = 1;
        assert!(state.flow_frame_memo(&q).is_none());
        state.inline_level = 0;
        q.reduce_depth = 1;
        assert!(state.flow_frame_memo(&q).is_none());
        q.reduce_depth = 0;
        state.replace_reduce_label((0, FlowId::new(0)), Some(FlowId::new(0)));
        assert!(state.flow_frame_memo(&q).is_none());
        state.replace_reduce_label((0, FlowId::new(0)), None);
        state.flow_analysis_disabled = true;
        assert!(state.flow_frame_memo(&q).is_none());
        state.flow_analysis_disabled = false;
        let key = q.memo_key.clone().unwrap();
        let memo = FrameMemo {
            reused_entry: false,
            key: key.clone(),
            checkpoints: 0,
            shadow: 0,
            shared_start: 0,
        };
        state.shared_flow.record(
            SharedFlow {
                transient: 1,
                ..shared
            },
            &mut 0,
        );
        state.flow_memo_finish(
            &q,
            memo,
            FlowId::new(2),
            FlowId::new(3),
            &Ok(shared.flow_type),
            pure(),
            2,
            5,
            None,
            false,
        );
        assert!(state.flow_memo.slots.is_empty());
    });
}

#[test]
fn shadow_comparison_detects_types_keys_registers_and_shared_effects() {
    with_program_state(&[("a.ts", "this;")], &CompilerOptions::default(), |state| {
        let reference = state
            .binder
            .source(0)
            .arena
            .node_ids()
            .find(|&n| state.kind_of(n) == SyntaxKind::ThisKeyword)
            .unwrap();
        let mut q = query(state, reference);
        let key = state.flow_memo_key(&mut q).unwrap();
        let ty = state.tables.intrinsics.string;
        let make_hit = || ShadowHit {
            flow: FlowId::new(1),
            hit: MemoHit {
                ty,
                height: 2,
                epoch: 0,
                flags: 0,
            },
            origin: ShadowOrigin {
                key: key.full.clone(),
                file: 0,
                flow: FlowId::new(1),
                reference,
            },
            before: pure(),
            height_before: 0,
            created_before: (0, 0, 0),
            shared_start: 0,
            shared_hash: shared_hash(&[]),
            ends_iteration: true,
            shared_node: None,
        };
        state.flow_memo_shadow_check(
            &q,
            &key,
            &Ok(FlowType::Type(ty)),
            pure(),
            2,
            make_hit(),
            None,
        );
        assert_eq!(state.flow_memo.stats.disagreements, 0);
        state.flow_memo_shadow_check(
            &q,
            &key,
            &Ok(FlowType::Incomplete(ty)),
            pure(),
            2,
            make_hit(),
            None,
        );
        state.flow_memo_shadow_check(
            &q,
            &key,
            &Ok(FlowType::Type(state.tables.intrinsics.number)),
            pure(),
            2,
            make_hit(),
            None,
        );
        let mut hit = make_hit();
        hit.origin.key = Arc::from(&b"wrong key"[..]);
        state.flow_memo_shadow_check(&q, &key, &Ok(FlowType::Type(ty)), pure(), 2, hit, None);
        for taint in [
            FrameTaint {
                transient: 0,
                ..pure()
            },
            FrameTaint {
                reference: 0,
                ..pure()
            },
            FrameTaint {
                flags: FLAG_EFFECTS,
                ..pure()
            },
        ] {
            state.flow_memo_shadow_check(
                &q,
                &key,
                &Ok(FlowType::Type(ty)),
                taint,
                2,
                make_hit(),
                None,
            );
        }
        state.flow_memo_shadow_check(
            &q,
            &key,
            &Ok(FlowType::Type(ty)),
            pure(),
            3,
            make_hit(),
            None,
        );
        state.shared_flow.record(
            SharedFlow {
                flow: FlowId::new(2),
                flow_type: FlowType::Type(ty),
                transient: 1,
                reference: UNTAINTED,
                height: 0,
                flags: 0,
            },
            &mut 0,
        );
        state.flow_memo_shadow_check(
            &q,
            &key,
            &Ok(FlowType::Type(ty)),
            pure(),
            2,
            make_hit(),
            None,
        );
        assert_eq!(state.flow_memo.stats.disagreements, 8);
        state.shared_flow.restore(Default::default());
        state.flow_memo_shadow_check(
            &q,
            &key,
            &Ok(FlowType::Type(ty)),
            pure(),
            2,
            make_hit(),
            Some(FlowId::new(2)),
        );
        assert_eq!(state.flow_memo.stats.disagreements, 9);
    });
}

#[test]
fn memo_depth_abort_unwinds_without_publishing_partial_answers() {
    let text = "function f(x: string | number, b: boolean) { while (b) { x; } }";
    with_program_state(&[("a.ts", text)], &CompilerOptions::default(), |state| {
        let reference = *identifiers(state, "x").last().unwrap();
        state.get_resolved_symbol(reference).unwrap();
        let condition = state.flow_node_of(reference).unwrap();
        assert!(state
            .flow_flags_of(0, condition)
            .intersects(FlowFlags::TRUE_CONDITION));
        let loop_node = state.flow_antecedent(0, condition);
        assert!(state
            .flow_flags_of(0, loop_node)
            .intersects(FlowFlags::LOOP_LABEL));
        state.flow_type_cache = Some(
            [(reference, state.tables.intrinsics.string)]
                .into_iter()
                .collect(),
        );
        let original_cache = state.flow_type_cache.clone();
        let epoch = state.flow_memo.type_cache_epoch;
        let diagnostics = state.diagnostics.len();
        for (flow, depth) in [
            (condition, FLOW_DEPTH_LIMIT - 1),
            (loop_node, FLOW_DEPTH_LIMIT - 2),
        ] {
            let shared_checkpoint = state.shared_flow.checkpoint();
            let mut q = query(state, reference);
            // A wider declared type forces the loop to inspect its back
            // edge instead of stopping at the first (initial-type) answer.
            q.declared_type = state.tables.intrinsics.unknown;
            q.memo_key = state.flow_memo_key(&mut q);
            q.memo_used = true;
            q.flow_depth = depth;
            let answer = state.get_type_at_flow_node(&mut q, flow).unwrap();
            assert_eq!(answer, FlowType::Type(state.tables.intrinsics.error));
            assert!(q.memo_aborted);
            assert!(!state.flow_analysis_disabled);
            assert_eq!(q.flow_depth, depth);
            assert_eq!(state.flow_memo.frame_depth(), 0);
            assert!(state.flow_loop_stack.is_empty());
            assert!(state.flow_loop_caches.is_empty());
            assert_eq!(state.flow_type_cache, original_cache);
            assert_eq!(state.flow_memo.type_cache_epoch, epoch);
            assert_eq!(state.diagnostics.len(), diagnostics);
            assert!(state.shared_flow.iter().all(|s| s.flow_type != answer));
            state.shared_flow.restore(shared_checkpoint);
            assert!(state.flow_memo.checkpoints.is_empty());
            assert!(state.flow_memo.shadow_hits.is_empty());
            let serial = state.flow_memo.serial;
            q.flow_depth = 0;
            assert_eq!(state.get_type_at_flow_node(&mut q, flow).unwrap(), answer);
            assert_eq!(state.flow_memo.serial, serial);
        }
    });
}

#[test]
#[cfg(feature = "flow-memo-shadow")]
fn cold_answers_replayed_after_expression_cache_warming_keep_cache_dependencies() {
    // Reduced from hono's buffer equality helper. The first flow walk can
    // compute an answer without a cache read; a later walk of the same graph
    // consumes the expression cache populated in the meantime.
    let lib = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../vendor/typescript-native/7.1.0-dev-aa814927/upstream/tsc/internal/bundled/libs/lib.es5.d.ts"
    ))
    .expect("vendored lib.es5.d.ts");
    let text = r#"
        export const equal = (a: ArrayBuffer, b: ArrayBuffer): boolean => {
            if (a === b) return true;
            if (a.byteLength !== b.byteLength) return false;
            const va = new DataView(a);
            const vb = new DataView(b);
            let i = va.byteLength;
            while (i--) {
                if (va.getUint8(i) !== vb.getUint8(i)) return false;
            }
            return true;
        };
    "#;
    with_program_state(
        &[("a.ts", text), ("lib.es5.d.ts", &lib)],
        &CompilerOptions::default(),
        |state| {
            state.check_source_file(0);
            assert!(state.flow_memo.stats.hits > 0);
            assert_eq!(state.flow_memo.stats.disagreements, 0);
        },
    );
}

#[test]
fn memo_walks_loops_reduce_labels_and_property_references_without_changing_answers() {
    let text = r#"
        function f(x: string | number, b: boolean, o: { p: string | number }) {
            while (b) {
                if (typeof x === "string") { const a: string = x; const c: string = x; x; x; }
                else { const a: number = x; const c: number = x; x; x; }
                try { if (b) { x = 1; continue; } break; }
                finally { b = false; }
            }
            if (typeof o.p === "string") { const s: string = o.p; const t: string = o.p; }
            try { if (typeof x === "number") { x; x; } }
            finally { if (b) x = "s"; }
            if (typeof x === "string") { const a: string = x; const c: string = x; x; x; }
            return x;
        }
    "#;
    with_program_state(&[("a.ts", text)], &CompilerOptions::default(), |state| {
        state.check_source_file(0);
        let rows: Vec<_> = state
            .diagnostics
            .iter()
            .filter(|d| {
                d.file_name.is_some() && d.category() == tsc_diagnostics::DiagnosticCategory::Error
            })
            .map(|d| d.code())
            .collect();
        assert!(rows.is_empty(), "{rows:?}");
        assert!(state.flow_memo.stats.stores > 0);
        assert!(state.flow_memo.stats.hits > 0);
        assert_eq!(state.flow_memo.stats.disagreements, 0);
        assert!(state.flow_memo.checkpoints.is_empty());
        assert!(state.flow_memo.shadow_hits.is_empty());
        assert_eq!(state.flow_memo.frame_depth(), 0);
        assert!(state.shared_flow.is_empty());
        assert!(state.flow_loop_stack.is_empty());
        assert!(state.reduce_label_overrides().is_empty());
    });
}

#[test]
fn shared_scan_mask_preserves_first_entry_and_restores_the_query_suffix() {
    let mut entries = SharedFlowState::default();
    let entry = |id, height: u16| SharedFlow {
        flow: FlowId::new(id),
        flow_type: FlowType::Type(TypeId::new(height.into())),
        transient: height.into(),
        reference: height.into(),
        height,
        flags: height as u8,
    };
    let outer = entries.begin_query();
    entries.record(entry(5, 1), &mut 0);
    entries.record(entry(5, 2), &mut 0);
    entries.record(entry(69, 3), &mut 0);
    assert!(std::ptr::eq(
        entries.find_in_query(0, FlowId::new(5)).unwrap(),
        &entries[0]
    ));
    assert!(std::ptr::eq(
        entries.find_in_query(0, FlowId::new(69)).unwrap(),
        &entries[2]
    ));
    assert!(entries.find_in_query(0, FlowId::new(133)).is_none());
    let inner = entries.begin_query();
    entries.record(entry(5, 4), &mut 0);
    assert!(std::ptr::eq(
        entries.find_in_query(inner.len, FlowId::new(5)).unwrap(),
        &entries[3]
    ));
    let candidate = entries.checkpoint();
    entries.record(entry(10, 5), &mut 0);
    entries.restore(candidate);
    assert_eq!(entries.query_mask, 1 << (FlowId::new(5).position() % 64));
    entries.restart_query(inner);
    assert_eq!(entries.query_mask, 0);
    assert!(entries.find_in_query(inner.len, FlowId::new(5)).is_none());
    entries.restore(inner);
    assert!(std::ptr::eq(
        entries.find_in_query(0, FlowId::new(5)).unwrap(),
        &entries[0]
    ));
    entries.restore(outer);
    assert_eq!(entries.checkpoint(), SharedFlowCheckpoint::default());
    entries.record(entry(63, 6), &mut 0);
    assert_eq!(entries.query_mask, 1);
    assert_eq!(entries.find_in_query(0, FlowId::new(63)).unwrap().height, 6);
    assert!(entries.find_in_query(0, FlowId::new(127)).is_none());
}
