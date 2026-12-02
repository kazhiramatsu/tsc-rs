//! A print's structural answers without a walk of the whole tree: restructured
//! subtrees are asked when they print, and a Block is a function body while
//! the function-like that holds it prints it.
use super::*;
use crate::{create_printer, transform_nodes, TransformArena, TransformRoot};
use tsc_syntax::{parse_source_file, SourceFile};

fn completed(file: &SourceFile) -> (TransformationResult<'static>, TransformNode) {
    let prefix = parse_source_file("prefix.ts", "prefix;", Default::default(), None);
    let mut arena = TransformArena::new();
    arena.add_source(&prefix, None);
    let source = arena.add_source(file, None);
    let root = arena.root(source).unwrap();
    let result = transform_nodes(
        arena,
        vec![TransformRoot::SourceFile(source)],
        vec![],
        false,
    )
    .unwrap();
    (result, root)
}

fn printer(target: ScriptTarget) -> Printer {
    create_printer(PrinterOptions::new(NewLineKind::LineFeed).with_target(target))
}

fn statements(file: &SourceFile) -> Vec<NodeId> {
    let statements = file
        .arena
        .node(file.root)
        .as_source_file()
        .unwrap()
        .statements
        .unwrap();
    file.arena.node_array(statements).nodes.to_vec()
}

#[test]
fn literal_tokens_answer_their_target_sensitive_facts() {
    let file = parse_source_file(
        "literals.ts",
        "1_000; 1n; 'text';",
        Default::default(),
        None,
    );
    let position = |kind: SyntaxKind| {
        file.arena
            .nodes()
            .iter()
            .position(|node| node.kind == kind)
            .unwrap()
    };
    let (numeric, bigint, string) = (
        position(SyntaxKind::NumericLiteral),
        position(SyntaxKind::BigIntLiteral),
        position(SyntaxKind::StringLiteral),
    );
    let (result, root) = completed(&file);
    let handle = |index: usize| {
        TransformNode::new(
            root.source(),
            NodeId::new(file.arena.node_base() + index as u32),
        )
    };
    for target in [
        ScriptTarget::ES2018,
        ScriptTarget::ES2021,
        ScriptTarget::ES_NEXT,
    ] {
        let printer = printer(target);
        assert_eq!(
            printer.is_structured(&result, handle(numeric)).unwrap(),
            target < ScriptTarget::ES2021
        );
        assert!(printer.is_structured(&result, handle(bigint)).unwrap());
        assert!(!printer.is_structured(&result, handle(string)).unwrap());
        // A token answers from its own record; nothing is stored for it.
        assert!(printer
            .emission_plan
            .structured_subtrees
            .borrow()
            .is_empty());
    }
}

#[test]
fn a_shared_restructured_body_answers_for_each_ancestor() {
    let mut file = parse_source_file(
        "shared.ts",
        "function a() { return 1n; } function b() { return 2; }",
        Default::default(),
        None,
    );
    let functions = statements(&file);
    let first = file
        .arena
        .node(functions[0])
        .as_function_declaration()
        .unwrap();
    let mut second = file
        .arena
        .node(functions[1])
        .as_function_declaration()
        .unwrap();
    let off_tree_body = second.body.unwrap();
    second.body = first.body;
    file.arena
        .set_data(functions[1], NodeData::FunctionDeclaration(second));
    let (result, root) = completed(&file);
    let handle = |node: NodeId| TransformNode::new(root.source(), node);
    let printer = printer(ScriptTarget::ES_NEXT);
    assert!(printer.is_structured(&result, root).unwrap());
    // Source file, two functions, the shared block and its return statement,
    // each walked once; the tokens are not stored.
    {
        let answers = printer.emission_plan.structured_subtrees.borrow();
        assert_eq!(answers.len(), 5);
        assert!(answers.values().all(|&structured| structured));
    }
    for node in [functions[0], functions[1], first.body.unwrap()] {
        assert!(printer.is_structured(&result, handle(node)).unwrap());
    }
    assert!(!printer
        .is_structured(&result, handle(off_tree_body))
        .unwrap());
}

#[test]
fn invalid_local_children_fail_the_question_in_depth_first_order() {
    let mut file = parse_source_file(
        "invalid.ts",
        "1_000; first; second;",
        Default::default(),
        None,
    );
    let statements = statements(&file);
    let numeric = file
        .arena
        .node(statements[0])
        .as_expression_statement()
        .unwrap()
        .expression
        .unwrap();
    let first_invalid = NodeId::new(u32::MAX - 2);
    let second_invalid = NodeId::new(u32::MAX - 1);
    for (statement, invalid) in [
        (statements[1], first_invalid),
        (statements[2], second_invalid),
    ] {
        file.arena.set_data(
            statement,
            NodeData::ExpressionStatement(tsc_syntax::nodes::ExpressionStatementData {
                expression: Some(invalid),
            }),
        );
    }
    let (result, root) = completed(&file);
    let printer = printer(ScriptTarget::ES2018);
    assert!(printer
        .is_structured(&result, TransformNode::new(root.source(), numeric))
        .unwrap());
    assert!(
        matches!(printer.is_structured(&result, root), Err(PrinterError::UnknownStatement(index)) if index == first_invalid.index())
    );
    let invalid_root = TransformNode::new(root.source(), first_invalid);
    assert!(
        matches!(printer.is_structured(&result, invalid_root), Err(PrinterError::Transform(TransformError::UnknownNode(node))) if node == invalid_root)
    );
}

#[test]
fn a_block_is_a_function_body_while_its_function_prints_it() {
    // `b`'s body becomes the plain block inside `a`'s body: printed by `b`
    // it is a function body (tsgo's emitSignatureAndBody calls
    // emitBlockFunctionBody), printed as `a`'s statement it is a block.
    let mut file = parse_source_file(
        "bodies.ts",
        "function a() { {} } function b() { }",
        Default::default(),
        None,
    );
    let functions = statements(&file);
    let first = file
        .arena
        .node(functions[0])
        .as_function_declaration()
        .unwrap();
    let first_body = first.body.unwrap();
    let block_statements = file
        .arena
        .node(first_body)
        .as_block()
        .unwrap()
        .statements
        .unwrap();
    let plain = file.arena.node_array(block_statements).nodes[0];
    let mut second = file
        .arena
        .node(functions[1])
        .as_function_declaration()
        .unwrap();
    second.body = Some(plain);
    file.arena
        .set_data(functions[1], NodeData::FunctionDeclaration(second));
    let (result, root) = completed(&file);
    let handle = |node: NodeId| TransformNode::new(root.source(), node);
    let (first_body, plain) = (handle(first_body), handle(plain));
    assert_eq!(
        Printer::function_body_block(&result, root.source(), plain.node()),
        Some(plain)
    );
    assert_eq!(
        Printer::function_body_block(&result, root.source(), functions[0]),
        None
    );
    let mut printer = printer(ScriptTarget::ES_NEXT);
    // A parsed function body answers from its parent outside any print.
    assert!(printer.is_function_body_block(&result, first_body).unwrap());
    assert!(!printer.is_function_body_block(&result, plain).unwrap());
    printer.with_function_body(Some(plain), |printer| {
        assert!(printer.is_function_body_block(&result, plain).unwrap());
        // A nested function-like takes its own body and gives it back.
        printer.with_function_body(None, |printer| {
            assert!(!printer.is_function_body_block(&result, plain).unwrap());
        });
        assert!(printer.is_function_body_block(&result, plain).unwrap());
    });
    assert!(!printer.is_function_body_block(&result, plain).unwrap());
    // Every print starts without one.
    printer.emission_plan.function_body = Some(plain);
    printer.start_emission_plan();
    assert_eq!(printer.emission_plan, EmissionPlan::default());
}
