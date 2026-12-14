use super::*;
use crate::containers::{get_module_instance_state, ModuleInstanceState};
use tsc_syntax::{parse_source_file, ParseOptions, SourceFile};

fn parse(text: &str) -> SourceFile {
    parse_source_file("main.ts", text, ParseOptions::default(), None)
}

fn bind(source: &mut SourceFile) -> Binder<'_> {
    // Leak the options for test lifetimes only.
    let mut binder = Binder::new(source);
    binder.bind_source_file();
    binder
}

#[test]
fn jsdoc_reference_contexts_match_expression_classification() {
    let source = parse(
        "/**\n\
             * See {@link ns.Member} and {@link ns#member}.\n\
             * @see Other#field\n\
             * @extends {Base<string>}\n\
             */\n\
             class Derived {}\n",
    );

    let links = find_nodes(&source, SyntaxKind::JSDocLink);
    assert_eq!(links.len(), 2);
    for link in links {
        let NodeData::JSDocLink(data) = &source.arena.node(link).data() else {
            unreachable!("kind/data agree");
        };
        let name = data.name.expect("parsed link name");
        assert!(crate::node_util::is_expression_node(&source, name));
    }

    let name_reference = find_nodes(&source, SyntaxKind::JSDocNameReference)
        .into_iter()
        .next()
        .expect("parsed @see name reference");
    let NodeData::JSDocNameReference(data) = &source.arena.node(name_reference).data() else {
        unreachable!("kind/data agree");
    };
    assert!(crate::node_util::is_expression_node(
        &source,
        data.name.expect("@see entity name"),
    ));
    assert!(find_nodes(&source, SyntaxKind::JSDocMemberName)
        .into_iter()
        .all(|node| crate::node_util::is_expression_node(&source, node)));

    let augments_type = find_nodes(&source, SyntaxKind::ExpressionWithTypeArguments)
        .into_iter()
        .find(|&node| {
            source.arena.node(node).parent.is_some_and(|parent| {
                source.arena.node(parent).kind == SyntaxKind::JSDocAugmentsTag
            })
        })
        .expect("parsed @extends type");
    assert!(!crate::node_util::is_expression_node(
        &source,
        augments_type,
    ));
}

fn find_nodes(source: &SourceFile, kind: SyntaxKind) -> Vec<NodeId> {
    (0..source.arena.len() as u32)
        .map(NodeId::new)
        .filter(|&id| source.arena.node(id).kind == kind)
        .collect()
}

fn diag_pins(binder: &Binder<'_>) -> Vec<(u32, u32, u32)> {
    binder
        .bind_diagnostics
        .iter()
        .map(|diag| (diag.code(), diag.start.unwrap(), diag.length.unwrap()))
        .collect()
}

#[test]
fn container_flags_table_pins() {
    let source = parse(
        "function f() { { let a; } }\n\
             const g = function() {};\n\
             const h = () => 1;\n\
             const o = { m() {} };\n\
             class C { m() {} constructor() {} }\n\
             interface I { m(): void }\n\
             namespace N { }\n\
             type T = { a: string };\n",
    );
    let flags = |id: NodeId| get_container_flags(&source, id);
    assert_eq!(flags(source.root).0, 1 | 4 | 32);
    let function = find_nodes(&source, SyntaxKind::FunctionDeclaration)[0];
    assert_eq!(flags(function).0, 1 | 4 | 32 | 8);
    let function_expression = find_nodes(&source, SyntaxKind::FunctionExpression)[0];
    assert_eq!(flags(function_expression).0, 1 | 4 | 32 | 8 | 16);
    let arrow = find_nodes(&source, SyntaxKind::ArrowFunction)[0];
    assert_eq!(flags(arrow).0, 1 | 4 | 32 | 8 | 16 | 256);
    let methods = find_nodes(&source, SyntaxKind::MethodDeclaration);
    assert_eq!(flags(methods[0]).0, 1 | 4 | 32 | 8 | 128);
    assert_eq!(flags(methods[1]).0, 1 | 4 | 32 | 8);
    let constructor = find_nodes(&source, SyntaxKind::Constructor)[0];
    assert_eq!(flags(constructor).0, 1 | 4 | 32 | 8);
    let interface = find_nodes(&source, SyntaxKind::InterfaceDeclaration)[0];
    assert_eq!(flags(interface).0, 1 | 64);
    let module = find_nodes(&source, SyntaxKind::ModuleDeclaration)[0];
    assert_eq!(flags(module).0, 1 | 32);
    let method_signature = find_nodes(&source, SyntaxKind::MethodSignature)[0];
    assert_eq!(flags(method_signature).0, 1 | 4 | 32 | 8 | 256);
    let blocks = find_nodes(&source, SyntaxKind::Block);
    assert_eq!(flags(blocks[0]).0, 2 | 32);
    assert_eq!(flags(blocks[1]).0, 0);
}

#[test]
fn property_declaration_is_flow_container_only_with_initializer() {
    let source = parse("class C { a = 1; b: string; }\n");
    let properties = find_nodes(&source, SyntaxKind::PropertyDeclaration);
    assert_eq!(get_container_flags(&source, properties[0]).0, 4);
    assert_eq!(get_container_flags(&source, properties[1]).0, 0);
}

#[test]
fn module_instance_state_pins() {
    let source = parse(
        "namespace A { interface I {} type T = I; }\n\
             namespace B { const enum E { X } }\n\
             namespace C { var v: number; }\n\
             namespace D { export { I2 }; interface I2 {} }\n\
             interface I2 {}\n",
    );
    let modules = find_nodes(&source, SyntaxKind::ModuleDeclaration);
    let state = |id: NodeId| get_module_instance_state(&source, id, &mut Default::default());
    assert_eq!(state(modules[0]), ModuleInstanceState::NonInstantiated);
    assert_eq!(state(modules[1]), ModuleInstanceState::ConstEnumOnly);
    assert_eq!(state(modules[2]), ModuleInstanceState::Instantiated);
    assert_eq!(state(modules[3]), ModuleInstanceState::NonInstantiated);
}

#[test]
fn end_to_end_bind_declares_top_level_symbols() {
    let mut source = parse(
        "function f(x: number) {}\nfunction f(x: string) {}\n\
             class C { m() {} }\ninterface I { a: string }\n\
             enum E { A, B }\nnamespace N { export const v = 1; }\n",
    );
    let binder = bind(&mut source);
    let locals = binder.locals.get(&binder.source.root).expect("file locals");
    // Overloads merged into one symbol.
    let f = locals["f"];
    assert_eq!(binder.symbols.symbol(f).declarations().len(), 2);
    // Class exports carry the synthetic prototype symbol.
    let class_symbol = locals["C"];
    assert!(binder
        .symbols
        .symbol(class_symbol)
        .exports()
        .contains_key("prototype"));
    assert!(binder
        .symbols
        .symbol(class_symbol)
        .members()
        .contains_key("m"));
    // Interface members, enum members (exports), namespace exports.
    assert!(binder
        .symbols
        .symbol(locals["I"])
        .members()
        .contains_key("a"));
    let enum_symbol = locals["E"];
    assert!(binder
        .symbols
        .symbol(enum_symbol)
        .exports()
        .contains_key("A"));
    let namespace_symbol = locals["N"];
    assert!(binder
        .symbols
        .symbol(namespace_symbol)
        .exports()
        .contains_key("v"));
    assert!(binder.bind_diagnostics.is_empty());
}

#[test]
fn duplicate_diagnostic_order_matches_functions_first_binding() {
    // Oracle pins: "var f: any;\nfunction f() {}" reports 2300 at
    // (21,1) then (4,1) because the FUNCTION binds first.
    let mut source = parse("var f: any;\nfunction f() {}");
    let binder = bind(&mut source);
    assert_eq!(diag_pins(&binder), [(2300, 21, 1), (2300, 4, 1)]);
}

#[test]
fn function_free_statement_lists_copied_between_arenas_bind_functions_first() {
    let mut source = parse("var f: any;\nfunction f() {}");
    let donor = parse("var f: any;\ndebugger      ;");
    let root = source.arena.node(source.root).statements_field().unwrap();
    let other = donor.arena.node(donor.root).statements_field().unwrap();
    assert!(donor.arena.is_known_function_free_statement_list(other));
    let record = donor.arena.node_arrays()[other.index() as usize].clone();
    let function = source.arena.node_array(root).nodes[1];
    *source.arena.node_array_mut(root) = record;
    let binder = bind(&mut source);
    assert_eq!(diag_pins(&binder), [(2300, 21, 1), (2300, 4, 1)]);
    let symbol = binder.locals[&binder.source.root]["f"];
    assert_eq!(binder.symbols.symbol(symbol).declarations()[0], function);
}

#[test]
fn function_free_statement_lists_bind_in_the_same_order_as_the_fallback() {
    let mut source = parse("namespace N { export let x; } { let a; let a; } const f = () => 1;");
    let mut ordinary = source.clone();
    let _ = ordinary.arena.nodes_mut();
    let optimized = bind(&mut source);
    let ordinary = bind(&mut ordinary);
    assert_eq!(optimized.locals, ordinary.locals);
    assert_eq!(optimized.node_symbol, ordinary.node_symbol);
    assert_eq!(optimized.node_flow, ordinary.node_flow);
    assert_eq!(optimized.flow, ordinary.flow);
    assert_eq!(optimized.symbols.len(), ordinary.symbols.len());
    assert_eq!(diag_pins(&optimized), diag_pins(&ordinary));
}

#[test]
fn module_always_strict_reserves_future_reserved_words() {
    // Oracle-pinned: `var private = 1; export {};` in a module file
    // reports 1214 (the Modules-are-automatically-strict variant)
    // at (4,7).
    let mut source = parse("var private = 1;\nexport {};\n");
    assert!(source.external_module_indicator.is_some());
    let binder = bind(&mut source);
    assert_eq!(diag_pins(&binder), [(1214, 4, 7)]);
}

#[test]
fn use_strict_prologue_flips_strict_mode() {
    let mut source = parse("\"use strict\";\nvar eval = 1;\n");
    let binder = bind(&mut source);
    // Oracle-pinned: 1100 Invalid use of 'eval' in strict mode @(18,4).
    assert_eq!(diag_pins(&binder), [(1100, 18, 4)]);
}

#[test]
fn export_assignment_conflict_reports_2528_end_to_end() {
    // Oracle pins from stage 3.2: "export default 1;\nexport default 2;"
    let mut source = parse("export default 1;\nexport default 2;");
    let binder = bind(&mut source);
    assert_eq!(diag_pins(&binder), [(2528, 0, 17), (2528, 18, 17)]);
}

#[test]
fn export_default_identifier_keeps_current_flow() {
    let mut source = parse("export default x;\nconst x = 'x';\n");
    let export = find_nodes(&source, SyntaxKind::ExportAssignment)[0];
    let expression = match &source.arena.node(export).data() {
        NodeData::ExportAssignment(data) => data.expression.expect("export expression"),
        _ => unreachable!(),
    };
    let binder = bind(&mut source);
    assert!(binder.node_flow.contains_key(&expression));
}

#[test]
fn external_module_file_symbol_and_export_links() {
    let mut source = parse("export function f() {}\nconst local = 1;\n");
    let binder = bind(&mut source);
    let file_symbol = binder.node_symbol[&binder.source.root];
    assert_eq!(binder.symbols.symbol(file_symbol).escaped_name, "\"main\"");
    assert!(binder
        .symbols
        .symbol(file_symbol)
        .exports()
        .contains_key("f"));
    // Local side of the exported function is linked.
    let locals = binder.locals.get(&binder.source.root).expect("locals");
    let local_f = locals["f"];
    assert!(binder.symbols.symbol(local_f).export_symbol().is_some());
    assert!(locals.contains_key("local"));
}

#[test]
fn infer_type_parameter_binds_into_conditional_type_locals() {
    let mut source = parse("type T<X> = X extends Array<infer U> ? U : never;\n");
    let binder = bind(&mut source);
    let conditional = find_nodes(binder.source, SyntaxKind::ConditionalType)[0];
    let locals = binder.locals.get(&conditional).expect("conditional locals");
    assert!(locals.contains_key("U"));
}

#[test]
fn ambient_module_pattern_and_export_modifier_diagnostics() {
    // Oracle pins: 'declare module "a*b*c" {}' -> 5061@(15,7);
    // 'export declare module "m" {}' -> 2668@(0,6).
    for (text, code, start, length) in [
        ("declare module \"a*b*c\" {}\n", 5061u32, 15u32, 7u32),
        ("export declare module \"m\" {}\n", 2668, 0, 6),
    ] {
        let mut source = parse(text);
        let binder = bind(&mut source);
        assert_eq!(diag_pins(&binder), [(code, start, length)], "case: {text}");
    }
    // A single star is a valid pattern; it lands in
    // patternAmbientModules.
    let mut source = parse("declare module \"good*\" {}\n");
    let binder = bind(&mut source);
    assert!(binder.bind_diagnostics.is_empty());
    assert_eq!(binder.pattern_ambient_modules.len(), 1);
    assert_eq!(binder.pattern_ambient_modules[0].0, "good");
}

// ---- stage 3.5 flow-shape pins (each names its tsc anchor) ----

fn flow_flags(binder: &Binder<'_>, id: crate::flow::FlowId) -> tsc_types::FlowFlags {
    binder.flow.flow(id).flags
}

#[test]
fn if_statement_join_has_two_antecedents_and_condition_nodes() {
    // bindIfStatement (43277) + createFlowCondition (43107): a
    // narrowable condition creates True/FalseCondition nodes; the
    // post-if label joins both branches.
    let mut source = parse("function f(x: any) { if (x) { x; } else { x; } x; }\n");
    let binder = bind(&mut source);
    let f = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    let end = binder.node_end_flow[&f];
    let end_flags = flow_flags(&binder, end);
    assert!(end_flags.intersects(tsc_types::FlowFlags::BRANCH_LABEL));
    assert_eq!(binder.flow.antecedents(end).len(), 2);
    for &antecedent in binder.flow.antecedents(end) {
        assert!(flow_flags(&binder, antecedent).intersects(
            tsc_types::FlowFlags::TRUE_CONDITION | tsc_types::FlowFlags::FALSE_CONDITION
        ));
    }
}

#[test]
fn non_narrowing_condition_creates_no_flow_nodes() {
    // createFlowCondition returns its antecedent for non-narrowing
    // expressions: both branches join the SAME node and the label
    // collapses back to Start.
    let mut source = parse("function f() { if (1) { } else { } }\n");
    let binder = bind(&mut source);
    let f = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    let end = binder.node_end_flow[&f];
    assert!(flow_flags(&binder, end).intersects(tsc_types::FlowFlags::START));
}

#[test]
fn while_loop_label_gets_entry_and_back_edge() {
    // bindWhileStatement (43218): preWhileLabel is a LoopLabel with
    // the entry edge and the loop-body back edge.
    let mut source = parse("function f(x: any) { while (x) { x; } }\n");
    let binder = bind(&mut source);
    let loop_labels: Vec<_> = (0..binder.flow.len() as u32)
        .map(crate::flow::FlowId::new)
        .filter(|&id| flow_flags(&binder, id).intersects(tsc_types::FlowFlags::LOOP_LABEL))
        .collect();
    assert_eq!(loop_labels.len(), 1);
    assert_eq!(binder.flow.antecedents(loop_labels[0]).len(), 2);
}

#[test]
fn code_after_return_is_unreachable() {
    // bindReturnOrThrow (43290) sets currentFlow = unreachableFlow;
    // bindChildren stamps the Unreachable node flag.
    let mut source = parse("function f() { return; f(); }\n");
    let binder = bind(&mut source);
    let statements = find_nodes(binder.source, SyntaxKind::ExpressionStatement);
    assert!(binder
        .flags_of(statements[0])
        .intersects(tsc_types::NodeFlags::UNREACHABLE));
    assert!(!binder.node_flow.contains_key(&statements[0]));
    // The function has an explicit return and NO implicit return.
    let f = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    assert!(!binder
        .flags_of(f)
        .intersects(tsc_types::NodeFlags::HAS_IMPLICIT_RETURN));
}

#[test]
fn try_finally_produces_reduce_labels() {
    // bindTryStatement (43332): finally wiring reduces through
    // ReduceLabel nodes.
    let mut source =
        parse("function f(x: any) { try { x(); } catch (e) { x; } finally { x; } x; }\n");
    let binder = bind(&mut source);
    let reduce_count = (0..binder.flow.len() as u32)
        .map(crate::flow::FlowId::new)
        .filter(|&id| flow_flags(&binder, id).intersects(tsc_types::FlowFlags::REDUCE_LABEL))
        .count();
    assert!(reduce_count >= 1, "expected ReduceLabel nodes, got none");
}

#[test]
fn narrowing_switch_creates_switch_clause_nodes() {
    // bindCaseBlock (43393) + createFlowSwitchClause (43123): a
    // narrowing switch expression yields per-clause SwitchClause
    // nodes plus the implicit-default clause (bindSwitchStatement).
    let mut source = parse(
            "function f(x: string | number) { switch (typeof x) { case \"string\": x; break; case \"number\": x; break; } x; }\n",
        );
    let binder = bind(&mut source);
    let switch_statement = find_nodes(binder.source, SyntaxKind::SwitchStatement)[0];
    let clauses: Vec<_> = (0..binder.flow.len() as u32)
        .map(crate::flow::FlowId::new)
        .filter(|&id| flow_flags(&binder, id).intersects(tsc_types::FlowFlags::SWITCH_CLAUSE))
        .collect();
    // 2 case clauses + the implicit default (clauseStart==clauseEnd==0).
    assert_eq!(clauses.len(), 3);
    let implicit_default = clauses.iter().any(|&id| {
        matches!(
            binder.flow.payload(id),
            crate::flow::FlowData::SwitchClause {
                switch_statement: s,
                clause_start: 0,
                clause_end: 0,
            } if s == switch_statement
        )
    });
    assert!(implicit_default);
    assert_eq!(
        binder.possibly_exhaustive.get(&switch_statement),
        Some(&false)
    );
}

#[test]
fn declaration_assignments_keep_loop_heads_and_ordinary_writes_distinct() {
    let mut source = parse(
        "let x = 1; const [,y] = [2,3]; x = y; for (const k in {}) {} for (const z of []) {}",
    );
    let binder = bind(&mut source);
    let assignments = binder
        .flow
        .nodes()
        .iter()
        .filter(|flow| flow.flags.intersects(tsc_types::FlowFlags::ASSIGNMENT))
        .map(|flow| {
            (
                kind_of(binder.source, flow.payload_node().unwrap()),
                flow.is_declaration_assignment(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        assignments,
        [
            (SyntaxKind::VariableDeclaration, true),
            (SyntaxKind::OmittedExpression, false),
            (SyntaxKind::BindingElement, true),
            (SyntaxKind::Identifier, false),
            (SyntaxKind::VariableDeclaration, false),
            (SyntaxKind::VariableDeclaration, false),
        ]
    );
}

#[test]
fn assignment_creates_flow_mutation_and_stamps_references() {
    // bindAssignmentTargetFlow (43462) + the Identifier flowNode
    // stamp in bindWorker.
    let mut source = parse("function f(x: any) { x = 1; x; }\n");
    let binder = bind(&mut source);
    let assignments = (0..binder.flow.len() as u32)
        .map(crate::flow::FlowId::new)
        .filter(|&id| flow_flags(&binder, id).intersects(tsc_types::FlowFlags::ASSIGNMENT))
        .count();
    assert_eq!(assignments, 1);
    // The trailing reference's flowNode is the Assignment node.
    let identifiers = find_nodes(binder.source, SyntaxKind::Identifier);
    let last_x = *identifiers.last().unwrap();
    let flow = binder
        .node_flow
        .get(&last_x)
        .expect("x carries a flow node");
    assert!(flow_flags(&binder, flow).intersects(tsc_types::FlowFlags::ASSIGNMENT));
}

#[test]
fn logical_expression_in_condition_adds_no_top_level_condition_nodes() {
    // bindCondition (43193): logical operators create their edges
    // during sub-expression binding — the a && b condition itself
    // adds no extra nodes on top.
    let mut source = parse("function f(a: any, b: any) { if (a && b) { a; } }\n");
    let binder = bind(&mut source);
    // Conditions come from `a` and from `b`, joined by the then/
    // else labels: the then-branch flow has 2 antecedents (a-true
    // via preRight collapse and b-true).
    let f = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    let end = binder.node_end_flow[&f];
    // post-if joins then-branch and else-label.
    assert!(flow_flags(&binder, end).intersects(tsc_types::FlowFlags::BRANCH_LABEL));
}

#[test]
fn optional_chain_creates_outermost_conditions() {
    // bindOptionalChain (43768): the outermost chain contributes
    // True/FalseCondition nodes.
    let mut source = parse("function f(a: any) { if (a?.b) { a; } }\n");
    let binder = bind(&mut source);
    let conditions = (0..binder.flow.len() as u32)
        .map(crate::flow::FlowId::new)
        .filter(|&id| {
            flow_flags(&binder, id).intersects(
                tsc_types::FlowFlags::TRUE_CONDITION | tsc_types::FlowFlags::FALSE_CONDITION,
            )
        })
        .count();
    assert!(
        conditions >= 2,
        "expected chain conditions, got {conditions}"
    );
}

#[test]
fn deep_binary_chain_binds_without_overflow() {
    // createBindBinaryExpressionFlow (43540) is a non-recursive
    // work-stack machine; a deep chain must not overflow.
    let mut text = String::from("const x = 1");
    for _ in 0..50_000 {
        text.push_str(" + 1");
    }
    text.push_str(";\n");
    let mut source = parse(&text);
    let binder = bind(&mut source);
    assert!(!binder.symbols.is_empty());
}

#[test]
fn labeled_statement_break_references_label() {
    // bindLabeledStatement (43437) + bindBreakOrContinueStatement
    // (43320): a referenced label keeps its flag clear; an
    // unreferenced label is stamped Unreachable.
    let mut source = parse("function f(x: any) { a: { if (x) break a; x; } b: { x; } }\n");
    let binder = bind(&mut source);
    let labels: Vec<_> = find_nodes(binder.source, SyntaxKind::LabeledStatement)
        .into_iter()
        .filter_map(
            |statement| match &binder.source.arena.node(statement).data() {
                NodeData::LabeledStatement(data) => data.label,
                _ => None,
            },
        )
        .collect();
    assert!(!binder
        .flags_of(labels[0])
        .intersects(tsc_types::NodeFlags::UNREACHABLE));
    assert!(binder
        .flags_of(labels[1])
        .intersects(tsc_types::NodeFlags::UNREACHABLE));
}

fn statement_labels(source: &SourceFile) -> Vec<NodeId> {
    find_nodes(source, SyntaxKind::LabeledStatement)
        .into_iter()
        .filter_map(|statement| match &source.arena.node(statement).data() {
            NodeData::LabeledStatement(data) => data.label,
            _ => None,
        })
        .collect()
}

#[test]
fn nested_function_break_cannot_see_outer_label() {
    // bindContainer (42734): a control-flow container saves and
    // CLEARS activeLabelList (42761/42781/42812), so `break outer`
    // inside a nested function finds no active label: no flow edge
    // crosses the function boundary and the outer label stays
    // unreferenced (stamped Unreachable).
    let mut source = parse("outer: { function f() { break outer; } }\n");
    let binder = bind(&mut source);
    let labels = statement_labels(binder.source);
    assert!(binder
        .flags_of(labels[0])
        .intersects(tsc_types::NodeFlags::UNREACHABLE));
    // The only BranchLabel is outer's post-statement label; the
    // nested break must not have added a second antecedent.
    let branch_labels: Vec<_> = (0..binder.flow.len() as u32)
        .map(crate::flow::FlowId::new)
        .filter(|&id| flow_flags(&binder, id).intersects(tsc_types::FlowFlags::BRANCH_LABEL))
        .collect();
    assert_eq!(branch_labels.len(), 1);
    assert_eq!(binder.flow.antecedents(branch_labels[0]).len(), 1);
}

#[test]
fn class_static_block_break_cannot_see_outer_label() {
    // ClassStaticBlockDeclaration is a control-flow container
    // (isImmediatelyInvoked keeps currentFlow flowing through, but
    // the label list still clears): its `break outer` finds nothing.
    let mut source = parse("outer: { class C { static { break outer; } } }\n");
    let binder = bind(&mut source);
    let labels = statement_labels(binder.source);
    assert!(binder
        .flags_of(labels[0])
        .intersects(tsc_types::NodeFlags::UNREACHABLE));
}

#[test]
fn label_list_restores_after_nested_container() {
    // The outer label is visible again once the nested function
    // ends: the trailing break references it (flag stays clear).
    let mut source = parse("outer: { function f() {} break outer; }\n");
    let binder = bind(&mut source);
    let labels = statement_labels(binder.source);
    assert!(!binder
        .flags_of(labels[0])
        .intersects(tsc_types::NodeFlags::UNREACHABLE));
}

fn parse_named(name: &str, text: &str, javascript_file: bool) -> SourceFile {
    parse_source_file(
        name,
        text,
        ParseOptions {
            script_kind: if javascript_file {
                tsc_syntax::ScriptKind::Js
            } else {
                tsc_syntax::ScriptKind::Ts
            },
            ..ParseOptions::default()
        },
        None,
    )
}

#[test]
fn declaration_file_root_gets_export_context_and_implicit_exports() {
    // setExportContextFlag (43902) reads the root's Ambient flag
    // (tsc sourceFlags): a .d.ts external module with no export
    // declarations is an implicit export context, so `declare
    // const Named` merges into exports.Named beside the exported
    // type alias (exportAsNamespace5's three.d.ts shape:
    // TypeAlias|BlockScopedVariable, 2 declarations).
    let mut source = parse_named(
        "three.d.ts",
        "export type Named = 0;\ndeclare const Named: 0;\n",
        false,
    );
    let binder = bind(&mut source);
    assert!(binder
        .flags_of(binder.source.root)
        .intersects(tsc_types::NodeFlags::EXPORT_CONTEXT));
    let file_symbol = binder.node_symbol[&binder.source.root];
    let named = binder.symbols.symbol(file_symbol).exports()["Named"];
    let named = binder.symbols.symbol(named);
    assert_eq!(named.declarations().len(), 2);
    assert!(named.flags.intersects(tsc_types::SymbolFlags::TYPE_ALIAS));
    assert!(named
        .flags
        .intersects(tsc_types::SymbolFlags::BLOCK_SCOPED_VARIABLE));
}

#[test]
fn javascript_file_flag_drives_js_return_targets() {
    // isInJSFile is flag-driven (parse option -> node flags), not
    // extension-sniffed: a JS function declaration gets a return
    // target and returnFlowNode (bindContainer 42777/42801); a TS
    // one does not.
    let mut js = parse_named("a.js", "function f() { return 1; }\n", true);
    let binder = bind(&mut js);
    let f = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    assert!(binder.node_return_flow.contains_key(&f));

    let mut ts = parse("function f() { return 1; }\n");
    let binder = bind(&mut ts);
    let f = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    assert!(!binder.node_return_flow.contains_key(&f));
}

/// setValueDeclaration (15190): an ambient non-assignment
/// declaration displaces an assignment-declaration
/// valueDeclaration only in a JS file, and isInJSFile is
/// flag-driven (root JavaScriptFile from ParseOptions), not
/// extension-sniffed — the file NAME says .ts in both directions
/// here. The expando symbol-producing bodies that feed assignment
/// declarations through addDeclarationToSymbol are live.
#[test]
fn set_value_declaration_ambient_displacement_reads_root_js_flag() {
    let text = "f.x = 1;\ndeclare var d: number;\n";
    for (javascript_file, ambient_wins) in [(true, true), (false, false)] {
        let mut source = parse_named("a.ts", text, javascript_file);
        let mut binder = Binder::new(&mut source);
        let assignment = find_nodes(binder.source, SyntaxKind::BinaryExpression)[0];
        let ambient = find_nodes(binder.source, SyntaxKind::VariableDeclaration)[0];
        assert!(crate::node_util::node_flags(binder.source, ambient).intersects(NodeFlags::AMBIENT));
        assert!(
            !crate::node_util::node_flags(binder.source, assignment).intersects(NodeFlags::AMBIENT)
        );
        let symbol = binder
            .symbols
            .alloc(SymbolFlags::NONE, crate::escape_leading_underscores("x"));
        binder.set_value_declaration(symbol, assignment);
        binder.set_value_declaration(symbol, ambient);
        let expected = if ambient_wins { ambient } else { assignment };
        assert_eq!(
            binder.symbols.symbol(symbol).value_declaration,
            Some(expected)
        );
    }
}

#[test]
fn assignment_declarations_bind_oracle_pinned_symbol_faces() {
    // Function expandos, descriptor members, CommonJS named exports and
    // export=. TypeScript 7.1 has no constructor functions or prototype
    // members: `this.i`, `F.prototype.p` and the `F.prototype` descriptor
    // declare nothing, so F has no Class flag and no members. tsgo declares
    // every expando Property|Assignment after the file is bound, and creates
    // no namespace, so F keeps its Function flag alone. The CommonJS named
    // exports are FunctionScopedVariables in the file's exports, and
    // `module.exports = F` is an Alias (its right side is an entity name).
    let mut source = parse_named(
        "a.js",
        "\
function F() { this.i = 1; }
F.s = function() {};
F[\"b\"] = 1;
F.prototype.p = 1;
F.prototype = { q: 1 };
Object.defineProperty(F, \"d\", { value: function() {} });
Object.defineProperty(F.prototype, \"g\", { get() { return 1; } });
exports.x = 1;
module.exports.y = 2;
module.exports = F;
",
        true,
    );
    let binder = bind(&mut source);
    let root_locals = &binder.locals[&binder.source.root];
    let f = root_locals["F"];
    let f_symbol = binder.symbols.symbol(f);
    assert_eq!(f_symbol.flags, SymbolFlags::FUNCTION);
    assert!(f_symbol.members().is_empty());
    assert_eq!(
        f_symbol
            .exports()
            .keys()
            .map(|name| name.as_str().expect("these test names are scalar"))
            .collect::<Vec<_>>(),
        ["s", "b", "prototype", "d"]
    );
    assert_eq!(
        binder.symbols.symbol(f_symbol.exports()["s"]).flags.bits(),
        67_108_868
    );
    assert_eq!(
        binder.symbols.symbol(f_symbol.exports()["b"]).flags.bits(),
        67_108_868
    );
    assert_eq!(
        binder
            .symbols
            .symbol(f_symbol.exports()["prototype"])
            .flags
            .bits(),
        67_108_868
    );
    assert_eq!(
        binder.symbols.symbol(f_symbol.exports()["d"]).flags.bits(),
        67_108_868
    );

    let file = binder.node_symbol[&binder.source.root];
    let file_symbol = binder.symbols.symbol(file);
    assert_eq!(file_symbol.flags, SymbolFlags::VALUE_MODULE);
    assert_eq!(
        file_symbol
            .exports()
            .keys()
            .map(|name| name.as_str().expect("these test names are scalar"))
            .collect::<Vec<_>>(),
        ["x", "y", InternalSymbolName::EXPORT_EQUALS]
    );
    assert_eq!(
        binder.symbols.symbol(file_symbol.exports()["x"]).flags,
        SymbolFlags::FUNCTION_SCOPED_VARIABLE
    );
    assert_eq!(
        binder.symbols.symbol(file_symbol.exports()["y"]).flags,
        SymbolFlags::FUNCTION_SCOPED_VARIABLE
    );
    assert_eq!(
        binder
            .symbols
            .symbol(file_symbol.exports()[InternalSymbolName::EXPORT_EQUALS])
            .flags,
        SymbolFlags::ALIAS
    );
    assert!(binder.common_js_module_indicator.is_some());
    assert!(binder
        .symbols
        .symbol(root_locals["module"])
        .flags
        .intersects(SymbolFlags::MODULE_EXPORTS));
}

#[test]
fn aliased_this_assignments_bind_nothing_and_dynamic_expandos_stay_late_bound() {
    // TypeScript 7.1 (tsgo) has no constructor functions and no aliased-`this`
    // routing: `var self = this; self.x = ...` declares nothing on F, and only
    // the top-level `F[key] = 3` expando records a late-bound assignment.
    let mut source = parse_named(
        "a.js",
        "\
const key = Symbol();
function F() {
    var self = this;
    self.x = 1;
    self[key] = 2;
}
function G() {
    var self = {};
    self.y = 1;
}
F[key] = 3;
",
        true,
    );
    let binder = bind(&mut source);
    let root_locals = &binder.locals[&binder.source.root];
    let f = root_locals["F"];
    let g = root_locals["G"];
    let f_symbol = binder.symbols.symbol(f);
    assert!(!f_symbol.flags.intersects(SymbolFlags::CLASS));
    assert!(!f_symbol.members().contains_key("x"));
    assert!(!f_symbol
        .members()
        .contains_key(InternalSymbolName::COMPUTED));
    assert_eq!(f_symbol.extras().assignment_declaration_members.len(), 1);
    assert!(
        !binder.symbols.symbol(g).members().contains_key("y"),
        "an object-valued local with the same spelling is not a this alias"
    );
}

#[test]
fn destructured_require_elements_bind_as_aliases_only_at_the_require_boundary() {
    // bindVariableDeclarationOrBindingElement 45004-45020 uses the
    // root VariableDeclaration for a BindingElement's require test.
    let mut source = parse_named(
        "a.js",
        "\
const { K: Renamed, V } = require('./mod');
const ordinary = { V: 1 };
const { V: local } = ordinary;
",
        true,
    );
    let binder = bind(&mut source);
    let elements = find_nodes(binder.source, SyntaxKind::BindingElement);
    assert_eq!(elements.len(), 3);
    for &element in &elements[..2] {
        let symbol = binder.node_symbol[&element];
        assert!(binder
            .symbols
            .symbol(symbol)
            .flags
            .intersects(SymbolFlags::ALIAS));
    }
    let ordinary = binder.node_symbol[&elements[2]];
    assert!(!binder
        .symbols
        .symbol(ordinary)
        .flags
        .intersects(SymbolFlags::ALIAS));
}

#[test]
fn common_js_aliases_of_exports_declare_nothing() {
    // TypeScript 7.1 (tsgo): `e.x = …` on an alias of `exports` or
    // `module.exports` is an expando of a variable whose initializer is no
    // function, class or empty object literal, so it declares nothing; the
    // entity name on the right of module.exports makes export= an Alias.
    let mut source = parse_named(
        "a.js",
        "\
const e = exports;
e.x = 1;
const m = module.exports;
m.y = 2;
function F() {}
const imported = F;
module.exports = imported;
",
        true,
    );
    let binder = bind(&mut source);
    let file = binder.node_symbol[&binder.source.root];
    let file_symbol = binder.symbols.symbol(file);
    assert_eq!(
        file_symbol
            .exports()
            .keys()
            .map(|name| name.as_str().expect("these test names are scalar"))
            .collect::<Vec<_>>(),
        [InternalSymbolName::EXPORT_EQUALS]
    );
    assert_eq!(
        binder
            .symbols
            .symbol(file_symbol.exports()[InternalSymbolName::EXPORT_EQUALS])
            .flags,
        SymbolFlags::ALIAS
    );
}

#[test]
fn export_equals_takes_the_type_exports_of_its_module() {
    // TypeScript 7.1 (tsgo bindCommonJSTypeExports, binder.go:1043-1054):
    // beside an `export=`, the type and namespace exports of a module source
    // file or an ambient module are also exports of the `export=` symbol,
    // which becomes a namespace module; value exports stay where they are.
    let mut ambient = parse_named(
        "a.d.ts",
        "declare module \"m\" {\n\
             function f(): void;\n\
             export = f;\n\
             export interface I {}\n\
             export const v: number;\n\
         }\n",
        false,
    );
    let mut module_file = parse_named(
        "m.ts",
        "function f() {}\nexport = f;\nexport type I = number;\nexport const v = 1;\n",
        false,
    );
    let ambient_module = find_nodes(&ambient, SyntaxKind::ModuleDeclaration)[0];
    let module_root = module_file.root;
    for (source, module) in [
        (&mut ambient, ambient_module),
        (&mut module_file, module_root),
    ] {
        let binder = bind(source);
        let module_symbol = binder.symbols.symbol(binder.node_symbol[&module]);
        let export_equals = binder
            .symbols
            .symbol(module_symbol.exports()[InternalSymbolName::EXPORT_EQUALS]);
        assert_eq!(
            export_equals.flags,
            SymbolFlags::ALIAS | SymbolFlags::NAMESPACE_MODULE
        );
        assert_eq!(
            export_equals
                .exports()
                .keys()
                .map(|name| name.as_str().expect("these test names are scalar"))
                .collect::<Vec<_>>(),
            ["I"]
        );
        assert_eq!(export_equals.exports()["I"], module_symbol.exports()["I"]);
    }
}

#[test]
fn common_js_require_indicator_requires_exactly_one_argument() {
    for (text, expected) in [
        ("require();\n", false),
        ("require('a', 'b');\n", false),
        ("require('a');\n", true),
    ] {
        let mut source = parse_named("a.js", text, true);
        let binder = bind(&mut source);
        assert_eq!(binder.common_js_module_indicator.is_some(), expected);
    }

    // bindWorker calls bindCallExpression only `if (isInJSFile(node))`
    // (_tsc.js:44460-44462): a require call leaves an otherwise-script
    // TypeScript source a global script (playwright-core's bootstrap.ts
    // keeps its top-level declarations in the declaration output).
    let mut source = parse_named("a.ts", "require('a');\n", false);
    let binder = bind(&mut source);
    assert!(binder.common_js_module_indicator.is_none());
    assert!(!binder.node_symbol.contains_key(&binder.source.root));
}

#[test]
fn checked_js_bare_require_variables_bind_as_aliases_unless_typed() {
    // tsgo IsVariableDeclarationInitializedToRequire: only an untyped bare
    // `require("…")` is an alias; a property of one is an ordinary variable.
    let mut source = parse_named(
        "a.js",
        "const bare = require('./m');\n\
             const accessed = require('./m').value;\n\
             /** @type {number} */ const typed = require('./m');\n",
        true,
    );
    let binder = bind(&mut source);
    let declarations = find_nodes(binder.source, SyntaxKind::VariableDeclaration);
    assert_eq!(declarations.len(), 3);
    let flags: Vec<_> = declarations
        .iter()
        .map(|declaration| binder.symbols.symbol(binder.node_symbol[declaration]).flags)
        .collect();
    assert_eq!(flags[0], SymbolFlags::ALIAS);
    for flags in &flags[1..] {
        assert!(flags.intersects(SymbolFlags::BLOCK_SCOPED_VARIABLE));
        assert!(!flags.intersects(SymbolFlags::ALIAS));
    }
}

#[test]
fn forced_external_module_still_accepts_common_js_assignments() {
    // tsc's boolean `true` externalModuleIndicator is represented
    // by the SourceFile root. Unlike a syntax indicator, it does
    // not block the CommonJS indicator or its exports.
    let mut source = parse_source_file(
        "a.js",
        "module.exports.x = 1;\n",
        ParseOptions {
            script_kind: tsc_syntax::ScriptKind::Js,
            force_external_module: true,
            ..ParseOptions::default()
        },
        None,
    );
    assert_eq!(source.external_module_indicator, Some(source.root));
    let binder = bind(&mut source);
    assert!(binder.common_js_module_indicator.is_some());
    let file = binder.node_symbol[&binder.source.root];
    assert!(binder.symbols.symbol(file).exports().contains_key("x"));
}

#[test]
fn nested_expando_initializer_shapes_match_tsgo() {
    let mut source = parse_named(
        "a.js",
        "\
function outer() {
    const empty = {};
    empty.x = 1;
    const rich = { a: 1 };
    rich.y = 1;
    const defaulted = defaulted || {};
    defaulted.z = 1;
    const called = (function () {})();
    called.w = 1;
}
",
        true,
    );
    // tsgo getInitializerSymbol (TypeScript 7.1): the empty object
    // literal's own symbol takes `x`; a non-empty literal, a defaulted
    // `x || {}` initializer and an IIFE take no expandos.
    let binder = bind(&mut source);
    let outer = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    let locals = &binder.locals[&outer];
    let empty_literal = find_nodes(binder.source, SyntaxKind::ObjectLiteralExpression)[0];
    assert!(binder
        .symbols
        .symbol(binder.node_symbol[&empty_literal])
        .exports()
        .contains_key("x"));
    for (name, member) in [
        ("empty", "x"),
        ("rich", "y"),
        ("defaulted", "z"),
        ("called", "w"),
    ] {
        assert!(
            !binder
                .symbols
                .symbol(locals[name])
                .exports()
                .contains_key(member),
            "{name}.{member}"
        );
    }
}

#[test]
fn jsdoc_typedef_and_properties_bind_real_declaration_nodes() {
    let mut source = parse_named(
        "a.js",
        "/**\n\
             * @typedef {Object} Required\n\
             * @property {number} required\n\
             */\n\
             const value = {};\n",
        true,
    );
    let binder = bind(&mut source);
    let alias = binder.locals[&binder.source.root]["Required"];
    let alias_symbol = binder.symbols.symbol(alias);
    assert!(alias_symbol.flags.intersects(SymbolFlags::TYPE_ALIAS));
    assert_eq!(alias_symbol.declarations().len(), 1);
    let typedef = alias_symbol.declarations()[0];
    assert_eq!(kind_of(binder.source, typedef), SyntaxKind::JSDocTypedefTag);
    let type_expression = match &binder.source.arena.node(typedef).data() {
        NodeData::JSDocTypedefTag(data) => data.type_expression.expect("type literal"),
        _ => unreachable!(),
    };
    let type_literal = match &binder.source.arena.node(type_expression).data() {
        NodeData::JSDocTypeExpression(data) => data.r#type.expect("wrapped type literal"),
        _ => type_expression,
    };
    assert_eq!(
        kind_of(binder.source, type_literal),
        SyntaxKind::JSDocTypeLiteral
    );
    let type_symbol = binder.node_symbol[&type_literal];
    let property = binder.symbols.symbol(type_symbol).members()["required"];
    let property_symbol = binder.symbols.symbol(property);
    assert!(property_symbol.flags.intersects(SymbolFlags::PROPERTY));
    assert_eq!(property_symbol.declarations().len(), 1);
    assert_eq!(
        kind_of(binder.source, property_symbol.declarations()[0]),
        SyntaxKind::JSDocPropertyTag
    );
}

#[test]
fn host_parameter_jsdoc_tag_does_not_redeclare_the_parameter() {
    let mut source = parse_named(
        "a.js",
        "/** @param {number} value */\nfunction f(value) {}\n",
        true,
    );
    let binder = bind(&mut source);
    let function = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    let parameter = find_nodes(binder.source, SyntaxKind::Parameter)[0];
    let tag = find_nodes(binder.source, SyntaxKind::JSDocParameterTag)[0];
    let symbol = binder.locals[&function]["value"];

    assert_eq!(binder.symbols.symbol(symbol).declarations(), [parameter]);
    assert!(!binder.node_symbol.contains_key(&tag));
}

#[test]
fn dotted_jsdoc_typedef_binds_namespace_then_leaf_alias() {
    let mut source = parse_named(
        "a.js",
        "/** @typedef {number} Types.Count */\nfunction host() {}\n",
        true,
    );
    let binder = bind(&mut source);
    let host = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    assert!(!binder.locals[&host].contains_key("Types"));
    let types = binder.locals[&binder.source.root]["Types"];
    let count = binder.symbols.symbol(types).exports()["Count"];
    let count = binder.symbols.symbol(count);

    assert!(count.flags.intersects(SymbolFlags::TYPE_ALIAS));
    assert_eq!(count.declarations().len(), 1);
    assert_eq!(
        kind_of(binder.source, count.declarations()[0]),
        SyntaxKind::JSDocTypedefTag
    );
}

#[test]
fn dotted_jsdoc_typedef_on_a_returning_function_merges_with_the_file_variable() {
    // tsgo reparses a typedef into a statement of its host's container
    // (reparser.go:74-125). The host's JSDoc is bound after a `return` has
    // made the flow unreachable, which must not declare the namespace in the
    // function as well; the namespace merges with the file's `Types`.
    let mut source = parse_named(
        "a.js",
        "const Types = {};\n\
             /** @typedef {number} Types.Count */\n\
             function host() { return 1; }\n",
        true,
    );
    let binder = bind(&mut source);
    let host = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    assert!(binder
        .locals
        .get(&host)
        .is_none_or(|locals| !locals.contains_key("Types")));
    let types = binder
        .symbols
        .symbol(binder.locals[&binder.source.root]["Types"]);
    assert!(types.flags.intersects(SymbolFlags::BLOCK_SCOPED_VARIABLE));
    assert!(types.flags.intersects(SymbolFlags::NAMESPACE_MODULE));
    assert_eq!(
        types
            .declarations()
            .iter()
            .map(|&declaration| kind_of(binder.source, declaration))
            .collect::<Vec<_>>(),
        [
            SyntaxKind::VariableDeclaration,
            SyntaxKind::ModuleDeclaration
        ]
    );
    assert!(types.exports().contains_key("Count"));
}

#[test]
fn dotted_jsdoc_typedef_merges_namespace_face_into_explicit_export_alias() {
    let mut source = parse_named(
        "a.js",
        "/**\n\
             * @namespace myTypes\n\
             * @global\n\
             * @type {Object<string, *>}\n\
             */\n\
             const myTypes = {};\n\
             /** @typedef {string} myTypes.typeA */\n\
             export { myTypes };\n",
        true,
    );
    let binder = bind(&mut source);
    let file = binder.node_symbol[&binder.source.root];
    let exported = binder.symbols.symbol(file).exports()["myTypes"];
    let exported = binder.symbols.symbol(exported);

    assert!(exported.flags.intersects(SymbolFlags::ALIAS));
    assert!(exported.flags.intersects(SymbolFlags::NAMESPACE_MODULE));
    assert!(exported
        .declarations()
        .iter()
        .any(|&declaration| kind_of(binder.source, declaration) == SyntaxKind::ExportSpecifier));
    assert!(exported
        .declarations()
        .iter()
        .any(|&declaration| kind_of(binder.source, declaration) == SyntaxKind::ModuleDeclaration));
}

#[test]
fn nameless_jsdoc_typedef_anchors_to_no_declaration() {
    // TypeScript 7.1 (tsgo): a typedef without a name is a type alias with a
    // missing name (TS1003); it does not take the name of the next
    // declaration (tsc 6.0 nameForNamelessJSDocTypedef), so `Types.Count`
    // creates no namespace and no type.
    let mut source = parse_named("a.js", "/** @typedef {number} */\nTypes.Count;\n", true);
    let binder = bind(&mut source);
    let locals = &binder.locals[&binder.source.root];
    assert!(!locals.contains_key("Types"));
    assert!(!locals.contains_key("Count"));
    let typedef = find_nodes(binder.source, SyntaxKind::JSDocTypedefTag)[0];
    let alias = binder.symbols.symbol(binder.node_symbol[&typedef]);
    assert_eq!(alias.flags, SymbolFlags::TYPE_ALIAS);
}

#[test]
fn jsdoc_import_clause_binds_in_host_enclosing_scope() {
    let mut source = parse_named(
        "a.js",
        "function f() {\n\
             /** @import { RootOnly } from \"./root\" */\n\
             /** @import { Foo } from \"./foo\" */\n\
             const value = 0;\n\
             }\n",
        true,
    );
    let import_tag = find_nodes(&source, SyntaxKind::JSDocImportTag)[0];
    assert_eq!(
        get_container_flags(&source, import_tag).0,
        ContainerFlags::IS_CONTAINER.0
            | ContainerFlags::IS_CONTROL_FLOW_CONTAINER.0
            | ContainerFlags::HAS_LOCALS.0
            | ContainerFlags::PROPAGATES_THIS_KEYWORD.0
    );

    let binder = bind(&mut source);
    let function = find_nodes(binder.source, SyntaxKind::FunctionDeclaration)[0];
    let locals = &binder.locals[&function];
    assert!(locals.contains_key("Foo"));
    assert!(binder
        .symbols
        .symbol(locals["Foo"])
        .flags
        .intersects(SymbolFlags::ALIAS));
    assert!(!binder.locals[&binder.source.root].contains_key("Foo"));
    assert!(binder.locals[&binder.source.root].contains_key("RootOnly"));
    assert!(!locals.contains_key("RootOnly"));
}

#[test]
fn jsdoc_template_callback_and_class_tags_use_effective_hosts() {
    let mut source = parse_named(
        "a.js",
        "/**\n\
             * @template T\n\
             * @callback Mapper\n\
             * @param {T} value\n\
             * @returns {T}\n\
             */\n\
             const mapper = null;\n\
             /** @class */\n\
             function C() {}\n",
        true,
    );
    let binder = bind(&mut source);
    let callback = find_nodes(binder.source, SyntaxKind::JSDocCallbackTag)[0];
    assert!(binder.locals[&callback].contains_key("T"));
    let signature = find_nodes(binder.source, SyntaxKind::JSDocSignature)[0];
    let signature_type = binder.node_symbol[&signature];
    assert!(binder
        .symbols
        .symbol(signature_type)
        .members()
        .contains_key(InternalSymbolName::CALL));

    // TypeScript 7.1 has no constructor functions: `@class` no longer adds
    // the Class flag.
    let class_function = binder.locals[&binder.source.root]["C"];
    let flags = binder.symbols.symbol(class_function).flags;
    assert!(flags.intersects(SymbolFlags::FUNCTION));
    assert!(!flags.intersects(SymbolFlags::CLASS));
}

#[test]
fn jsdoc_type_bare_property_access_declares_nothing() {
    // TypeScript 7.1 binds no special property declarations: a JSDoc-typed
    // `F.count;` statement is an expression, not a declaration of `count`.
    let mut source = parse_named(
        "a.js",
        "function F() {}\n\
             /** @type {number} */\n\
             F.count;\n",
        true,
    );
    let binder = bind(&mut source);
    let function = binder.locals[&binder.source.root]["F"];
    assert!(!binder
        .symbols
        .symbol(function)
        .exports()
        .contains_key("count"));
}

#[test]
fn jsdoc_visibility_tags_contribute_effective_modifier_flags() {
    let source = parse_named(
        "a.js",
        "class C {\n\
             /**\n\
             * @private\n\
             * @readonly\n\
             * @deprecated\n\
             */\n\
             value;\n\
             }\n",
        true,
    );
    let property = find_nodes(&source, SyntaxKind::PropertyDeclaration)[0];
    let flags = crate::node_util::get_combined_modifier_flags(&source, property);
    assert!(flags.intersects(ModifierFlags::PRIVATE));
    assert!(flags.intersects(ModifierFlags::READONLY));
    // tsgo: a `@deprecated` tag is the host's node flag
    // (IsDeprecatedDeclarationWithCachedFlags), never a modifier flag.
    assert!(!flags.intersects(ModifierFlags::DEPRECATED));
}

#[test]
fn function_in_block_reports_nothing_like_tsgo() {
    // tsgo's binder never reports TS1250 (its message helper,
    // binder.go:1380, has no caller) and reads no options: a function
    // declaration in a block is block scoped and reported nowhere.
    let mut source = parse("{ function g() {} }\n");
    let mut binder = Binder::new(&mut source);
    binder.bind_source_file();
    assert_eq!(diag_pins(&binder), []);
}

#[test]
fn expandos_bind_on_initializer_symbols_after_the_file() {
    // tsgo bindDeferredExpandoAssignment (TypeScript 7.1): a const (or
    // JavaScript) variable hands its expando members to the initializer's
    // own symbol; the lookup runs after the whole file, so a later class is
    // found; a missing entity creates no namespace or global augmentation.
    let mut source = parse_named(
        "a.js",
        "const f = function () {};\nf.a = 1;\nC.b = 2;\nclass C {}\nmissing.c = 3;\nf.nested.d = 4;\n",
        true,
    );
    let binder = bind(&mut source);
    let locals = &binder.locals[&binder.source.root];
    let function_expression = find_nodes(binder.source, SyntaxKind::FunctionExpression)[0];
    let function_symbol = binder
        .symbols
        .symbol(binder.node_symbol[&function_expression]);
    assert_eq!(
        function_symbol
            .exports()
            .keys()
            .map(|name| name.as_str().expect("these test names are scalar"))
            .collect::<Vec<_>>(),
        ["a"]
    );
    assert!(binder.symbols.symbol(locals["f"]).exports().is_empty());
    assert!(binder
        .symbols
        .symbol(locals["C"])
        .exports()
        .contains_key("b"));
    assert!(!locals.contains_key("missing"));
}

#[test]
fn only_an_unreachable_executable_node_carries_unreachable_after_bind() {
    // tsgo bindChildren (binder.go:1645-1660) stamps Unreachable on an
    // unreachable potentially-executable node and clears nothing; the
    // source starts with the parser's flags.
    let mut source = parse("function f() { a(); return; b(); }\n");
    let statements = find_nodes(&source, SyntaxKind::ExpressionStatement);
    assert_eq!(statements.len(), 2);
    let flags = |binder: &Binder<'_>| {
        statements
            .iter()
            .map(|&statement| {
                binder
                    .flags_of(statement)
                    .intersects(tsc_types::NodeFlags::UNREACHABLE)
            })
            .collect::<Vec<_>>()
    };
    let first = bind(&mut source);
    assert_eq!(flags(&first), [false, true]);
    // A second bind of the same tree preserves the reachability result.
    let second = bind(&mut source);
    assert_eq!(flags(&second), [false, true]);
}

#[test]
fn the_parsers_symbol_bound_covers_the_symbols_of_the_declarations_it_counts() {
    use tsc_syntax::arena::FILE_SYMBOLS;
    let bound_and_used = |source: &mut SourceFile| {
        let binder = bind(source);
        (
            binder.source.arena.symbol_bound(),
            u32::try_from(binder.symbols.len()).expect("few symbols"),
        )
    };
    // Declarations whose every counted node declares its count: the bound is
    // the bind's symbols and the file-level allowance.
    for text in [
        // The file's symbol, `a`'s local and its export twin.
        "export const a = 1;\n",
        // Also K's prototype, `__constructor`, and `x` as a parameter and
        // as a member of K.
        "export class K { constructor(private x: number) {} }\n",
        // A function type's signature and `__type`, and its parameter.
        "export type F = (a: number) => void;\n",
        // The inner names of a dotted namespace are exported (the import
        // makes the file a module, which has a symbol of its own).
        "import \"m\";\nnamespace A.B { export const c = 1; }\n",
        // Expando members of a function and of a const's arrow function
        // (whose `__function` symbol takes them).
        "export function f() {}\nf.a = 0;\nf.b = 0;\nf[\"c\"] = 0;\n",
        "export const g = () => {};\ng.x = 1;\n",
    ] {
        let (bound, used) = bound_and_used(&mut parse(text));
        assert_eq!(bound, used + FILE_SYMBOLS, "{text}");
    }
    // An upper bound for the rest: destructuring, an assignment to a member
    // of an object (no expando) and of `this` (not an entity name), an
    // ambient namespace (an export context), a CommonJS file and a JSON file.
    let mut sources = [
        parse("export const { b, c: [d] } = e, f = 1;\nexport default function () {}\n"),
        parse("const o = { p: 1 };\no.p = 2;\nclass C { q = 0; m() { this.q = 1; } }\n"),
        parse_named(
            "types.d.ts",
            "declare namespace NS { const a: number; function f(): void; class C {} \
             namespace Inner { let v: string; } }\nexport {};\n",
            false,
        ),
        parse_named(
            "a.js",
            "module.exports = { a: 1 };\nexports.b = 2;\nfunction F() { this.d = 4; }\n\
             F.prototype.e = function () {};\n/** @typedef {number} N */\n",
            true,
        ),
        tsc_syntax::parse_json_source_text_from_snapshot(
            "a.json",
            tsc_diagnostics::TextSnapshot::new(
                "{ \"a\": { \"b\": [1, { \"c\": 2 }] } }".to_owned(),
                tsc_diagnostics::DocumentVersion::default(),
            ),
        ),
    ];
    for source in &mut sources {
        let (bound, used) = bound_and_used(source);
        assert!(used <= bound, "{:?}: {used} > {bound}", source.file_name);
    }
}

#[test]
fn contextual_identifier_keyword_filter_preserves_reserved_words_and_spans() {
    // Pinned to main-cd0aba55d CLI output in the lane's 14-case golden set.
    for word in [
        "implements",
        "interface",
        "let",
        "package",
        "private",
        "protected",
        "public",
        "static",
        "yield",
    ] {
        let text = format!("var {word} = 1; export {{}};\n");
        let mut source = parse(&text);
        assert!(source.parse_diagnostics.is_empty(), "{word}");
        let binder = bind(&mut source);
        assert_eq!(diag_pins(&binder), [(1214, 4, word.len() as u32)], "{word}");
    }
    let mut source = parse("var await = 1; export {};\n");
    let binder = bind(&mut source);
    assert_eq!(diag_pins(&binder), [(1262, 4, 5)]);
}

#[test]
fn contextual_identifier_keyword_filter_keeps_identifier_names_and_contextual_words() {
    for text in [
        "const obj={private:1,protected:2,public:3,static:4,yield:5,await:6,implements:7,interface:8}; obj.private; obj.await; interface I { private: number; await: number; yield: number } export {};\n",
        "var type=1; var async=2; var of=3; var get=4; export {};\n",
    ] {
        let mut source=parse(text);
        assert!(source.parse_diagnostics.is_empty());
        let binder=bind(&mut source);
        assert!(binder.bind_diagnostics.is_empty(),"{text}");
    }
}

#[test]
fn contextual_identifier_keyword_filter_keeps_escaped_display_and_parse_gate() {
    let mut source = parse("var \\u0070rivate=1; export {};\n");
    assert!(source.parse_diagnostics.is_empty());
    let binder = bind(&mut source);
    assert_eq!(binder.bind_diagnostics.len(), 1);
    assert_eq!(binder.bind_diagnostics[0].code(), 1214);
    assert_eq!(binder.bind_diagnostics[0].start, Some(4));
    let mut source = parse("var private=1; var x = ; export {};\n");
    assert!(!source.parse_diagnostics.is_empty());
    let binder = bind(&mut source);
    assert!(binder.bind_diagnostics.is_empty());
}

#[test]
fn unclassified_stored_names_keep_contextual_diagnostics() {
    let mut source = parse("var private = 1;\nexport {};\n");
    let id = find_nodes(&source, SyntaxKind::Identifier)
        .into_iter()
        .find(|&id| {
            source
                .arena
                .node(id)
                .as_identifier()
                .unwrap()
                .escaped_text
                .identifier_text()
                == "private"
        })
        .unwrap();
    let legacy = EscapedName::from_index(tsc_store::names::push_str("private"));
    let mut data = source.arena.node(id).as_identifier().unwrap();
    data.escaped_text = legacy;
    source.arena.set_data(id, NodeData::Identifier(data));
    let binder = bind(&mut source);
    assert_eq!(diag_pins(&binder), [(1214, 4, 7)]);
}

thread_local! {
    static REFERENCE_BIND_SPINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn reference_bind_enabled() -> bool {
    REFERENCE_BIND_SPINE.with(std::cell::Cell::get)
}

// Original bind entry/spine from our31600d085 baseline. Only the method name
// and the child continuation's explicit kind argument differ.
impl BinderWorker<'_> {
    pub(super) fn bind_reference_spine(&mut self, node: Option<NodeId>) {
        let Some(node) = node else { return };
        // A TS identifier has no child/container or JSDoc work. Keep its
        // binding outside the declaration dispatch and its larger frame.
        let kind = kind_of(self.source, node);
        if kind == SyntaxKind::Identifier && !self.is_in_js_file() {
            self.bind_identifier(node);
            return;
        }
        // A function declaration of a statement list binds before the other
        // statements; tsgo's namespaces reparsed from its JSDoc are statements
        // of their own, bound in their place (bind_each_functions_first).
        let functions_first = kind == SyntaxKind::FunctionDeclaration
            && parent_of(self.source, node).is_some_and(|parent| {
                matches!(
                    kind_of(self.source, parent),
                    SyntaxKind::SourceFile | SyntaxKind::Block | SyntaxKind::ModuleBlock
                )
            });
        if !functions_first {
            self.bind_reparsed_jsdoc_namespaces(node);
        }
        self.bind_worker(node, kind);
        if kind as u16 > SyntaxKind::LastToken as u16 {
            let container_flags = get_container_flags_for_kind(self.source, node, kind);
            if container_flags == ContainerFlags::NONE {
                self.bind_children(node, kind);
            } else {
                self.bind_container(node, container_flags);
            }
        } else {
            self.bind_jsdoc(node);
        }
    }
}

#[test]
fn known_kind_continuations_match_the_original_binding_spine() {
    fn bind_reference(source: &mut SourceFile) -> crate::BindData {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                REFERENCE_BIND_SPINE.with(|flag| flag.set(self.0));
            }
        }
        let _restore = Restore(REFERENCE_BIND_SPINE.with(|flag| flag.replace(true)));
        Binder::bind_local(source).into_bind_data()
    }
    let fixtures = [
        ("types.ts", "export interface Box<T> { value: T; read<U>(x: U): T; } type M<T> = { readonly [K in keyof T]?: T[K] }; type C<T> = T extends Box<infer U> ? U[] : never; export { Box as B };", tsc_syntax::ScriptKind::Ts),
        ("flow.ts", "function f({x = 0, ...rest}: any, y = 1) { outer: for (let i = 0; i < 3; i++) { if (x) continue outer; try { x ||= y; if (rest) break; } catch (e) { x = e; } finally { y++; } } switch (x) { case 1: return y; default: throw rest; } x++; } const a = () => 1;", tsc_syntax::ScriptKind::Ts),
        ("class.ts", "class C { #x = 1; static value = 0; get x() { return this.#x; } set x(v) { this.#x = v; } constructor(public y: number) {} method<T>(v: T) { return v; } static { this.value++; } } class D extends C { method(v: any) { return super.method(v); } }", tsc_syntax::ScriptKind::Ts),
        ("merge.ts", "namespace N { export function f() {} export interface I {} } namespace N { export const x = 1; } function g() {} function g() {} const duplicate = 1; const duplicate = 2; export = N;", tsc_syntax::ScriptKind::Ts),
        ("legacy.js", "/** @typedef {object} ns.Shape @property {number} x */
function F() { this.x = 1; } F.prototype.m = function() { return this.x; }; exports.F = F; module.exports.extra = 1; /** @param {ns.Shape} value */ function use(value) { if (value) return value.x; return; }", tsc_syntax::ScriptKind::Js),
        ("ui.tsx", "namespace JSX { export interface IntrinsicElements { div: any; } } export const view = <div data-x={1}>{items.map(x => <div>{x}</div>)}</div>;", tsc_syntax::ScriptKind::Tsx),
        ("recover.ts", "function f( { return; } class C { private ; get x( { } const x = ; export { missing as };", tsc_syntax::ScriptKind::Ts),
    ];
    for (name, text, script_kind) in fixtures {
        for js_doc_parsing_mode in [
            tsc_syntax::JSDocParsingMode::ParseAll,
            tsc_syntax::JSDocParsingMode::ParseForTypeErrors,
        ] {
            let options = ParseOptions {
                script_kind,
                js_doc_parsing_mode,
                ..ParseOptions::default()
            };
            let mut actual_source = parse_source_file(name, text, options.clone(), None);
            let mut expected_source = parse_source_file(name, text, options, None);
            let actual = Binder::bind_local(&mut actual_source).into_bind_data();
            let expected = bind_reference(&mut expected_source);
            macro_rules! same {
                ($($field:ident),* $(,)?) => { $(assert_eq!(actual.$field, expected.$field, "{}: {}", name, stringify!($field));)* };
            }
            same!(
                common_js_module_indicator,
                symbols,
                node_symbol,
                node_local_symbol,
                locals,
                bind_diagnostics,
                classifiable_names,
                assigned_symbol_ids,
                private_name_serial_base,
                next_symbol_id,
                next_container,
                pattern_ambient_modules,
                unreachable_flow,
                node_flow,
                node_end_flow,
                node_return_flow,
                node_flow_when_true,
                node_flow_when_false,
                possibly_exhaustive,
                node_fallthrough_flow,
                emit_flags
            );
            // The frozen pool includes reduce-label lists as well as labels.
            assert_eq!(format!("{:?}", actual.flow), format!("{:?}", expected.flow));
            assert_eq!(actual.flow.len(), expected.flow.len());
            for index in 0..actual.flow.len() as u32 {
                let id = FlowId::new(index);
                assert_eq!(
                    actual.flow.flow(id),
                    expected.flow.flow(id),
                    "{name}: flow {index}"
                );
                assert_eq!(actual.flow.antecedents(id), expected.flow.antecedents(id));
            }
            assert_eq!(actual_source.arena.len(), expected_source.arena.len());
            assert_eq!(
                actual_source.arena.node_arrays(),
                expected_source.arena.node_arrays()
            );
            for id in actual_source.arena.node_ids() {
                let a = actual_source.arena.node(id);
                let e = expected_source.arena.node(id);
                assert_eq!(
                    (a.kind, a.pos, a.end, a.flags, a.parent),
                    (e.kind, e.pos, e.end, e.flags, e.parent),
                    "{name}: {id:?}"
                );
                assert_eq!(a.data(), e.data(), "{name}: payload {id:?}");
            }
        }
    }
}
