use crate::relate::RelationKind;
use crate::relpin::find_probe_annotation;
use crate::state::test_support::with_program_state;
use tsc_types::CompilerOptions;

#[test]
fn simple_relation_flag_guards_match_the_full_worker_in_both_directions() {
    let source = "enum E { A, B }\n\
        function test<T>() {\n\
        let a: any; let b: unknown; let c: undefined; let d: null; let e: void; let f: never;\n\
        let g: string; let h: 'x'; let i: number; let j: 1; let k: boolean; let l: symbol;\n\
        let m: object; let n: {}; let o: { x: T }; let p: T; let q: T & string;\n\
        let r: string | number; let s: {} | null | undefined; let t: E; let u: E.A;\n\
        let v: keyof T; let w: T[keyof T]; let x: T extends string ? T : never;\n\
        }";
    for strict in [true, false] {
        let options = CompilerOptions {
            strict: Some(strict),
            ..Default::default()
        };
        with_program_state(&[("a.ts", source)], &options, |state| {
            let mut types = vec![state.tables.intrinsics.wildcard];
            for name in 'a'..='x' {
                let node =
                    find_probe_annotation(state.binder.source(0), &name.to_string()).unwrap();
                types.push(state.get_type_from_type_node(node).unwrap());
            }
            for &source in &types {
                for &target in &types {
                    let s = state.tables.flags_of(source).bits();
                    let t = state.tables.flags_of(target).bits();
                    if super::exact_enum_member_pair(s, t) {
                        continue;
                    }
                    for relation in RelationKind::ALL {
                        let full = state
                            .simple_type_relation_worker(source, target, relation, None, s, t)
                            .unwrap();
                        let guarded = state
                            .is_simple_type_related_to(source, target, relation)
                            .unwrap();
                        assert_eq!(
                            guarded, full,
                            "{s:#x} -> {t:#x}, {relation:?}, strict={strict}"
                        );
                    }
                }
            }
        });
    }
}

#[test]
fn unequal_literal_rejection_is_symmetric_and_respects_enum_values_and_freshness() {
    let text = "enum E { A = 1, B = 2, C = 'x' } enum F { A = 1, C = 'x' }
        let a: E.A; let b: E.B; let c: E.C; let d: F.A; let e: F.C;
        let f: 1; let g: 'x'; let h: 1n; let i: 2n; let j: string;";
    with_program_state(&[("a.ts", text)], &CompilerOptions::default(), |state| {
        let mut cases = Vec::new();
        for name in 'a'..='j' {
            let node = find_probe_annotation(state.binder.source(0), &name.to_string()).unwrap();
            let ty = state.get_type_from_type_node(node).unwrap();
            cases.push(ty);
        }
        assert!(state.unequal_value_literals(cases[0], cases[1]));
        assert!(state.unequal_value_literals(cases[7], cases[8]));
        for (a, b) in [(0, 3), (2, 4), (0, 5), (2, 6), (2, 9)] {
            assert!(!state.unequal_value_literals(cases[a], cases[b]));
        }
        for i in 0..9 {
            let literal = cases[i];
            let fresh = state.tables.get_fresh_type_of_literal_type(literal);
            assert!(!state.unequal_value_literals(literal, fresh));
            cases.push(fresh);
        }
        for &a in &cases {
            for &b in &cases {
                let reject = state.unequal_value_literals(a, b);
                assert_eq!(reject, state.unequal_value_literals(b, a));
                if reject {
                    for relation in [
                        RelationKind::Subtype,
                        RelationKind::StrictSubtype,
                        RelationKind::Comparable,
                    ] {
                        assert!(!state.is_type_related_to(a, b, relation).unwrap());
                    }
                }
            }
        }
    });
}
