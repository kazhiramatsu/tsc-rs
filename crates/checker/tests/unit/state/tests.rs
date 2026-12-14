use tsc_types::{CompilerOptions, SymbolFlags, TypeSystemPropertyName};

use super::test_support::with_program_state;
use super::ResolutionTarget;
use crate::links::LinkSlot;

#[test]
fn diagnostic_deduplication_uses_js_values_before_utf8_output() {
    use tsc_diagnostics::{gen, JsString};

    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let lead = JsString::from_code_units(&[0xd800]);
        let other = JsString::from_code_units(&[0xd801]);
        let replacement = JsString::from("\u{fffd}");
        let before = state.diagnostics.len();
        let first = state.error_at_js(None, &gen::Duplicate_identifier_0, &[lead.as_js()]);
        let second = state.error_at_js(None, &gen::Duplicate_identifier_0, &[other.as_js()]);
        let third = state.error_at_js(None, &gen::Duplicate_identifier_0, &[replacement.as_js()]);
        assert_eq!([first, second, third], [before, before + 1, before + 2]);
        // The output encoding agrees, but neither reporting path may use it
        // to merge the different message values.
        assert_eq!(
            state.diagnostics[first].message.text.to_string_lossy(),
            state.diagnostics[second].message.text.to_string_lossy()
        );
        assert_eq!(
            state.diagnostics[first].message.text.to_string_lossy(),
            state.diagnostics[third].message.text.to_string_lossy()
        );
        assert_eq!(
            state.error_at_js(None, &gen::Duplicate_identifier_0, &[lead.as_js()]),
            first
        );
        assert_eq!(
            state.lookup_or_issue_error_js(None, &gen::Duplicate_identifier_0, &[other.as_js()]),
            second
        );
        assert_eq!(
            state.error_at(None, &gen::Duplicate_identifier_0, &["\u{fffd}"]),
            third
        );
        assert_eq!(state.diagnostics.len(), before + 3);
    });
}

#[test]
fn resolution_stack_flags_same_target_same_property_cycles() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let s = state.binder.create_symbol(
            SymbolFlags::PROPERTY,
            tsc_types::EscapedName::from_escaped_value(("s".to_owned()).into()),
        );
        assert!(
            state.push_type_resolution(ResolutionTarget::Symbol(s), TypeSystemPropertyName::TYPE)
        );
        // Same (target, kind) again: a cycle — every entry from the
        // cycle start is flagged false.
        assert!(
            !state.push_type_resolution(ResolutionTarget::Symbol(s), TypeSystemPropertyName::TYPE)
        );
        assert!(!state.pop_type_resolution());
    });
}

#[test]
fn resolution_stack_distinguishes_property_names() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let s = state.binder.create_symbol(
            SymbolFlags::PROPERTY,
            tsc_types::EscapedName::from_escaped_value(("s".to_owned()).into()),
        );
        assert!(
            state.push_type_resolution(ResolutionTarget::Symbol(s), TypeSystemPropertyName::TYPE)
        );
        // One symbol can be mid-resolution for Type while safely
        // resolving DeclaredType (checker-foundations §1.2).
        assert!(state.push_type_resolution(
            ResolutionTarget::Symbol(s),
            TypeSystemPropertyName::DECLARED_TYPE
        ));
        assert!(state.pop_type_resolution());
        assert!(state.pop_type_resolution());
    });
}

#[test]
fn resolution_stack_resolved_intermediate_breaks_cycle_scan() {
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let s = state.binder.create_symbol(
            SymbolFlags::PROPERTY,
            tsc_types::EscapedName::from_escaped_value(("s".to_owned()).into()),
        );
        let u = state.binder.create_symbol(
            SymbolFlags::PROPERTY,
            tsc_types::EscapedName::from_escaped_value(("u".to_owned()).into()),
        );
        assert!(
            state.push_type_resolution(ResolutionTarget::Symbol(u), TypeSystemPropertyName::TYPE)
        );
        assert!(
            state.push_type_resolution(ResolutionTarget::Symbol(s), TypeSystemPropertyName::TYPE)
        );
        // s's Type resolves while both are on the stack: the scan
        // stops at the first entry whose property is already
        // resolved (resolutionTargetHasProperty), so re-pushing u
        // is NOT a cycle.
        let any = state.tables.intrinsics.any;
        state
            .links
            .set_symbol_type(state.speculation_depth, s, LinkSlot::Resolved(any));
        assert!(
            state.push_type_resolution(ResolutionTarget::Symbol(u), TypeSystemPropertyName::TYPE)
        );
        assert!(state.pop_type_resolution());
        assert!(state.pop_type_resolution());
        assert!(state.pop_type_resolution());
    });
}

#[test]
fn index_info_readers_share_storage_and_keep_replaced_snapshots() {
    use super::{IndexInfo, ResolvedMembers};
    use crate::member_table::MemberTable;
    use tsc_types::TypeId;

    let info = IndexInfo {
        key_type: TypeId::new(1),
        value_type: TypeId::new(2),
        is_readonly: false,
        declaration: None,
        components: None,
        is_enum_number_index_info: false,
        is_any_base_type_index_info: false,
    };
    let mut members = ResolvedMembers::new(
        MemberTable::with_capacity(0),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![info],
    );
    let snapshot = members.index_info_list();
    let second_reader = members.index_info_list();
    assert_eq!(snapshot.as_ptr(), members.index_infos().as_ptr());
    assert_eq!(snapshot.as_ptr(), second_reader.as_ptr());
    members.set_index_infos(Vec::new());
    assert!(members.index_infos().is_empty());
    assert_eq!(snapshot[0].value_type, TypeId::new(2));
    let mut changed = snapshot.to_vec();
    changed[0].is_readonly = true;
    assert!(!snapshot[0].is_readonly);
}

#[test]
fn detached_storage_outlives_its_borrowed_program_views() {
    use std::sync::mpsc;
    use std::time::Duration;
    struct Block {
        started: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl Drop for Block {
        fn drop(&mut self) {
            self.started.send(()).unwrap();
            self.release.recv().unwrap();
        }
    }
    struct Done(mpsc::Sender<()>);
    impl Drop for Done {
        fn drop(&mut self) {
            self.0.send(()).unwrap();
        }
    }
    let (started, starting) = mpsc::channel();
    let (release, releasing) = mpsc::channel();
    crate::finished_storage::defer(Block {
        started,
        release: releasing,
    });
    starting.recv_timeout(Duration::from_secs(10)).unwrap();
    with_program_state(
        &[(
            "a.ts",
            "interface Box<T> { value: T }; declare const box: Box<string>;",
        )],
        &CompilerOptions::default(),
        |state| {
            state.tables.get_string_literal_type("owned payload");
            state.defer_finished_storage();
            assert_eq!(state.tables.len(), 0);
        },
    );
    // The helper was blocked throughout destruction of the Program borrows.
    release.send(()).unwrap();
    let (done, finished) = mpsc::channel();
    crate::finished_storage::defer(Done(done));
    finished.recv_timeout(Duration::from_secs(10)).unwrap();
}

#[test]
fn compact_signatures_preserve_full_counts_flags_and_optional_lists() {
    use super::{Signature, SignatureId, SignatureKind};
    use tsc_types::{SignatureFlags, TypeFlags, TypeId};
    let last = TypeId::new(u32::MAX - 1);
    let mut signature = Signature::new();
    signature.flags = SignatureFlags::from_bits(-1);
    signature.resolved_return_type = Some(last);
    signature.set_min_argument_count(u32::MAX);
    signature.set_from_method(true);
    signature.set_isolated_signature_kind(Some(SignatureKind::Construct));
    signature.set_type_parameters(Some(Box::new([])));
    signature.set_composite_signatures(Some(Box::new([SignatureId::new(9)])));
    signature.set_composite_kind(Some(TypeFlags::INTERSECTION));
    assert_eq!(signature.min_argument_count(), u32::MAX);
    assert_eq!(signature.flags.bits(), -1);
    assert_eq!(signature.resolved_return_type, Some(last));
    assert!(signature.is_from_method());
    assert_eq!(
        signature.isolated_signature_kind(),
        Some(SignatureKind::Construct)
    );
    assert!(signature.has_type_parameters());
    assert_eq!(signature.type_parameters(), Some([].as_slice()));
    assert_eq!(
        signature.take_type_parameters().as_deref(),
        Some([].as_slice())
    );
    assert!(signature.has_no_type_parameters());
    assert_eq!(
        signature.composite_signatures(),
        Some([SignatureId::new(9)].as_slice())
    );
    signature.set_composite_signatures(None);
    signature.set_composite_kind(None);
    assert!(signature.composite_signatures().is_none());
    signature.set_composite_kind(Some(TypeFlags::UNION));
    assert_eq!(signature.composite_kind(), Some(TypeFlags::UNION));
    assert!(signature.composite_signatures().is_none());
    signature.set_composite_signatures(Some(Box::new([])));
    signature.set_composite_kind(None);
    assert_eq!(signature.composite_signatures(), Some([].as_slice()));
    signature.set_composite_signatures(None);
    assert!(signature.composite_kind().is_none());
    assert_eq!(signature.min_argument_count(), u32::MAX);
}

#[test]
fn signature_predicate_memos_distinguish_unknown_negative_and_untyped_assertions() {
    use super::{Signature, SignatureId};
    use crate::narrow::{TypePredicate, TypePredicateKind};
    use tsc_types::{TypeFlags, TypeId};
    let mut signature = Signature::new();
    assert!(signature.type_predicate().is_none());
    signature.set_type_predicate(None);
    assert!(matches!(signature.type_predicate(), Some(None)));
    signature.set_type_predicate(Some(TypePredicate {
        kind: TypePredicateKind::AssertsIdentifier,
        parameter_name: Some("value".into()),
        parameter_index: 0,
        ty: None,
    }));
    assert!(matches!(signature.type_predicate(),Some(Some(predicate)) if predicate.ty.is_none()));
    signature.set_type_parameters(Some(Box::new([TypeId::new(8)])));
    signature.set_composite_signatures(Some(Box::new([SignatureId::new(9)])));
    signature.set_composite_kind(Some(TypeFlags::UNION));
    signature.set_erased_signature_cache(Some(SignatureId::new(10)));
    signature.resolved_return_type = Some(TypeId::new(11));
    let full = signature.clone();
    assert!(full.type_predicate().is_none());
    assert_eq!(full.erased_signature_cache(), Some(SignatureId::new(10)));
    let fresh = signature.without_caches();
    assert!(fresh.type_predicate().is_none());
    assert!(fresh.erased_signature_cache().is_none());
    assert!(fresh.resolved_return_type.is_none());
    assert_eq!(fresh.type_parameters(), signature.type_parameters());
    assert_eq!(
        fresh.composite_signatures(),
        signature.composite_signatures()
    );
    assert_eq!(fresh.composite_kind(), Some(TypeFlags::UNION));
    signature.set_type_predicate(None);
    assert!(matches!(signature.type_predicate(), Some(None)));
}

#[test]
fn colliding_member_lookups_check_the_table_and_clear_on_generation_wrap() {
    use super::{ResolvedMembers, MEMBER_GROUPS, RECENT_MEMBERS};
    use crate::member_table::HashedName;
    with_program_state(&[("a.ts", "")], &CompilerOptions::default(), |state| {
        let name = tsc_types::EscapedName::from_identifier_escaped_text("same");
        let key = HashedName::new(name);
        let symbol = state.binder.create_symbol(SymbolFlags::PROPERTY, name);
        let mut record = ResolvedMembers::default();
        record.members.insert(&state.binder, symbol);
        let first = state.alloc_members(record);
        let ty = crate::state::TypeId::new(0);
        for _ in 1..RECENT_MEMBERS {
            state.alloc_members(ResolvedMembers::default());
        }
        let other = state.alloc_members(ResolvedMembers::default());
        assert_eq!(state.lookup_member(ty, first, key), Some(symbol));
        assert_eq!(state.lookup_member(ty, other, key), None);
        assert_eq!(state.lookup_member(ty, first, key), Some(symbol));

        let group = first.position() as usize % MEMBER_GROUPS;
        state.member_lookups.generations[group] = u32::MAX;
        *state.members_mut(first) = ResolvedMembers::default();
        assert_eq!(state.lookup_member(ty, first, key), None);
    });
}
