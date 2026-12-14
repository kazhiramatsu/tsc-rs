//! tsc utility ports the binder needs: modifier flags, declaration
//! names, JSDoc host/tag lookup, dynamic-name predicates, and error
//! spans. Anchors are into the vendored `_tsc.js`.

use crate::symbols::escape_leading_underscores;
use tsc_syntax::{
    for_each_child_array, NodeArrayId, NodeData, NodeId, NodeLookup, SourceFile, SyntaxKind,
};
use tsc_types::{EscapedName, JsStr, JsString, ModifierFlags, NodeFlags};

pub fn node_flags(tree: &impl NodeLookup, id: NodeId) -> NodeFlags {
    NodeFlags::from_bits(tree.node(id).flags)
}

pub fn parent_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    tree.node(id).parent
}

pub fn kind_of(tree: &impl NodeLookup, id: NodeId) -> SyntaxKind {
    tree.node(id).kind
}

/// tsc-port: isJSDocConstructSignature @6.0.3
/// tsc-hash: 8f800e8468ab175a7b37510bd6af5a2527bfb269a775e24c299a6b547cb60982
/// tsc-span: _tsc.js:15299-15303
pub fn is_jsdoc_construct_signature(tree: &impl NodeLookup, node: NodeId) -> bool {
    let Some(data) = tree.node(node).as_js_doc_function_type() else {
        return false;
    };
    let Some(parameter) = data
        .parameters
        .and_then(|parameters| tree.node_array(parameters).nodes.first().copied())
    else {
        return false;
    };
    let Some(data) = tree.node(parameter).as_parameter() else {
        return false;
    };
    data.name.is_some_and(|name| {
        matches!(
            &tree.node(name).data(),
            NodeData::Identifier(data) if data.escaped_text == "new"
        )
    })
}

pub fn is_jsdoc_type_alias(tree: &impl NodeLookup, node: NodeId) -> bool {
    matches!(
        kind_of(tree, node),
        SyntaxKind::JSDocTypedefTag | SyntaxKind::JSDocCallbackTag
    )
}

pub fn jsdoc_full_name(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    match &tree.node(node).data() {
        NodeData::JSDocTypedefTag(data) => data.full_name,
        NodeData::JSDocCallbackTag(data) => data.full_name,
        _ => None,
    }
}

pub fn jsdoc_type_expression(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    match &tree.node(node).data() {
        NodeData::JSDocCallbackTag(data) => data.type_expression,
        NodeData::JSDocOverloadTag(data) => data.type_expression,
        NodeData::JSDocParameterTag(data) => data.type_expression,
        NodeData::JSDocPropertyTag(data) => data.type_expression,
        NodeData::JSDocReturnTag(data) => data.type_expression,
        NodeData::JSDocSatisfiesTag(data) => data.type_expression,
        NodeData::JSDocThisTag(data) => data.type_expression,
        NodeData::JSDocThrowsTag(data) => data.type_expression,
        NodeData::JSDocTypeTag(data) => data.type_expression,
        NodeData::JSDocTypedefTag(data) => data.type_expression,
        _ => None,
    }
}

/// tsc-port: getJSDocRoot @6.0.3
/// tsc-hash: fde1a04a62f04dca02d69fdd109ba7580c4892c11a8a7dd56c2e40e7326bec00
/// tsc-span: _tsc.js:15525-15527
pub fn get_jsdoc_root(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let mut current = parent_of(tree, node);
    while let Some(candidate) = current {
        if kind_of(tree, candidate) == SyntaxKind::JSDoc {
            return Some(candidate);
        }
        current = parent_of(tree, candidate);
    }
    None
}

/// tsgo parser.go parseListIndex: the type alias or import declaration its
/// reparser makes of a `@typedef`, `@callback` or `@import` tag is propagated
/// out of any list but a source file's or a block's statements (class and
/// object literal members, parameters, switch clauses, …) to the nearest such
/// list, before the element being parsed there — the statement the comment's
/// host is part of. That statement is the declaration's host: a typedef in a
/// class body is declared in the file (and exported with it), not in the
/// class (webpack's `JavascriptParser` reported one unused).
pub fn jsdoc_statement_host(tree: &impl NodeLookup, host: NodeId) -> NodeId {
    let mut node = host;
    while let Some(parent) = parent_of(tree, node) {
        if matches!(
            kind_of(tree, parent),
            SyntaxKind::SourceFile | SyntaxKind::Block | SyntaxKind::ModuleBlock
        ) {
            return node;
        }
        node = parent;
    }
    node
}

/// tsc-port: getJSDocHost @6.0.3
/// tsc-hash: b693b84ddd06dca629b90d76ea5060d059793320ad0b808c90a9bd575cbccbe1
/// tsc-span: _tsc.js:15515-15524
pub fn get_jsdoc_host(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let js_doc = get_jsdoc_root(tree, node)?;
    let host = parent_of(tree, js_doc)?;
    let docs = tree.node(host).js_doc()?;
    (tree.node_array(docs).nodes.last().copied() == Some(js_doc)).then_some(host)
}

pub fn get_source_of_assignment(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let NodeData::ExpressionStatement(statement) = &tree.node(node).data() else {
        return None;
    };
    let expression = statement.expression?;
    let NodeData::BinaryExpression(binary) = &tree.node(expression).data() else {
        return None;
    };
    binary
        .operator_token
        .is_some_and(|token| kind_of(tree, token) == SyntaxKind::EqualsToken)
        .then(|| crate::assignment::get_right_most_assigned_expression(tree, expression))
}

pub fn get_source_of_defaulted_assignment(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let NodeData::ExpressionStatement(statement) = &tree.node(node).data() else {
        return None;
    };
    let expression = statement.expression?;
    let NodeData::BinaryExpression(binary) = &tree.node(expression).data() else {
        return None;
    };
    if crate::assignment::get_assignment_declaration_kind(tree, expression)
        == crate::assignment::AssignmentDeclarationKind::None
    {
        return None;
    }
    let right = binary.right?;
    let NodeData::BinaryExpression(defaulted) = &tree.node(right).data() else {
        return None;
    };
    let operator = defaulted.operator_token.map(|token| kind_of(tree, token));
    matches!(
        operator,
        Some(SyntaxKind::BarBarToken | SyntaxKind::QuestionQuestionToken)
    )
    .then_some(defaulted.right)
    .flatten()
}

pub fn get_single_variable_of_variable_statement(
    tree: &impl NodeLookup,
    node: NodeId,
) -> Option<NodeId> {
    let NodeData::VariableStatement(statement) = &tree.node(node).data() else {
        return None;
    };
    let list = statement.declaration_list?;
    let NodeData::VariableDeclarationList(list) = &tree.node(list).data() else {
        return None;
    };
    list.declarations
        .and_then(|declarations| tree.node_array(declarations).nodes.first().copied())
}

pub fn get_single_initializer_of_variable_statement_or_property_declaration(
    tree: &impl NodeLookup,
    node: NodeId,
) -> Option<NodeId> {
    match &tree.node(node).data() {
        NodeData::VariableStatement(_) => {
            let declaration = get_single_variable_of_variable_statement(tree, node)?;
            match &tree.node(declaration).data() {
                NodeData::VariableDeclaration(data) => data.initializer,
                _ => None,
            }
        }
        NodeData::PropertyDeclaration(data) => data.initializer,
        NodeData::PropertyAssignment(data) => data.initializer,
        _ => None,
    }
}

pub fn get_nested_module_declaration(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let NodeData::ModuleDeclaration(data) = &tree.node(node).data() else {
        return None;
    };
    data.body
        .filter(|&body| kind_of(tree, body) == SyntaxKind::ModuleDeclaration)
}

/// tsc-port: getEffectiveJSDocHost @6.0.3
/// tsc-hash: ca435509b2c5c1c6e598a84874ed1acb719e56d826668972fc0fd3a374dfaee3
/// tsc-span: _tsc.js:15509-15514
pub fn get_effective_jsdoc_host(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let host = get_jsdoc_host(tree, node)?;
    get_source_of_defaulted_assignment(tree, host)
        .or_else(|| get_source_of_assignment(tree, host))
        .or_else(|| {
            get_single_initializer_of_variable_statement_or_property_declaration(tree, host)
        })
        .or_else(|| get_single_variable_of_variable_statement(tree, host))
        .or_else(|| get_nested_module_declaration(tree, host))
        .or(Some(host))
}

/// tsc-port: getHostSignatureFromJSDoc @6.0.3
/// tsc-hash: 9b5b1bbaafdcf0b45d4aa46856b689a0795ac0eda656dec2cf3159b905045bb4
/// tsc-span: _tsc.js:15502-15508
pub fn get_host_signature_from_jsdoc(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let host = get_effective_jsdoc_host(tree, node)?;
    if let NodeData::PropertySignature(data) = &tree.node(host).data() {
        if let Some(r#type) = data.r#type {
            if is_function_like_kind(kind_of(tree, r#type))
                || kind_of(tree, r#type) == SyntaxKind::JSDocSignature
            {
                return Some(r#type);
            }
        }
    }
    (is_function_like_kind(kind_of(tree, host))
        || kind_of(tree, host) == SyntaxKind::JSDocSignature)
        .then_some(host)
}

fn jsdoc_tags(tree: &impl NodeLookup, doc: NodeId) -> &[NodeId] {
    let NodeData::JSDoc(data) = &tree.node(doc).data() else {
        return &[];
    };
    data.tags
        .map(|tags| tree.node_array(tags).nodes)
        .unwrap_or(&[])
}

fn owns_jsdoc_tag(tree: &impl NodeLookup, host: NodeId, tag: NodeId) -> bool {
    if !matches!(
        kind_of(tree, tag),
        SyntaxKind::JSDocTypeTag | SyntaxKind::JSDocSatisfiesTag
    ) {
        return true;
    }
    let Some(doc) = parent_of(tree, tag) else {
        return true;
    };
    if kind_of(tree, doc) != SyntaxKind::JSDoc {
        return true;
    }
    let Some(doc_parent) = parent_of(tree, doc) else {
        return true;
    };
    kind_of(tree, doc_parent) != SyntaxKind::ParenthesizedExpression || doc_parent == host
}

fn visit_owned_jsdoc_tags_from_attachment(
    tree: &impl NodeLookup,
    host: NodeId,
    docs: NodeArrayId,
    visitor: &mut impl FnMut(NodeId) -> bool,
) -> bool {
    let docs = tree.node_array(docs).nodes;
    let last = docs.last().copied();
    for &doc in docs {
        for &tag in jsdoc_tags(tree, doc) {
            if Some(doc) != last && kind_of(tree, tag) != SyntaxKind::JSDocOverloadTag {
                continue;
            }
            if (Some(doc) != last || owns_jsdoc_tag(tree, host, tag)) && visitor(tag) {
                return true;
            }
        }
    }
    false
}

fn is_assignment_expression_node(tree: &impl NodeLookup, node: NodeId) -> bool {
    let NodeData::BinaryExpression(data) = &tree.node(node).data() else {
        return false;
    };
    data.operator_token
        .is_some_and(|token| is_assignment_operator(kind_of(tree, token)))
}

fn get_next_jsdoc_comment_location(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let parent = parent_of(tree, node)?;
    if matches!(
        kind_of(tree, parent),
        SyntaxKind::PropertyAssignment
            | SyntaxKind::ExportAssignment
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::ReturnStatement
    ) || kind_of(tree, parent) == SyntaxKind::ExpressionStatement
        && kind_of(tree, node) == SyntaxKind::PropertyAccessExpression
        || get_nested_module_declaration(tree, parent).is_some()
        || is_assignment_expression_node(tree, node)
    {
        return Some(parent);
    }
    if let Some(grand) = parent_of(tree, parent) {
        if get_single_variable_of_variable_statement(tree, grand) == Some(node)
            || is_assignment_expression_node(tree, parent)
        {
            return Some(grand);
        }
        if let Some(great) = parent_of(tree, grand) {
            if get_single_variable_of_variable_statement(tree, great).is_some()
                || get_single_initializer_of_variable_statement_or_property_declaration(tree, great)
                    == Some(node)
                || get_source_of_defaulted_assignment(tree, great).is_some()
            {
                return Some(great);
            }
        }
    }
    None
}

fn visit_owned_jsdoc_tags(
    tree: &impl NodeLookup,
    host: NodeId,
    mut visitor: impl FnMut(NodeId) -> bool,
) {
    let initializer = match &tree.node(host).data() {
        NodeData::BindingElement(data) => data.initializer,
        NodeData::Parameter(data) => data.initializer,
        NodeData::PropertyAssignment(data) => data.initializer,
        NodeData::PropertyDeclaration(data) => data.initializer,
        NodeData::PropertySignature(data) => data.initializer,
        NodeData::VariableDeclaration(data) => data.initializer,
        _ => None,
    };
    if initializer
        .and_then(|initializer| tree.node(initializer).js_doc())
        .is_some_and(|docs| visit_owned_jsdoc_tags_from_attachment(tree, host, docs, &mut visitor))
    {
        return;
    }

    let mut location = Some(host);
    while let Some(node) = location {
        if tree.node(node).js_doc().is_some_and(|docs| {
            visit_owned_jsdoc_tags_from_attachment(tree, host, docs, &mut visitor)
        }) {
            return;
        }
        location = get_next_jsdoc_comment_location(tree, node);
    }
}

/// AST-only port of tsc getJSDocTypeTag. JSDoc attachments are
/// materialized by the parser; binder must never rescan source text.
pub fn get_jsdoc_type_tag(tree: &impl NodeLookup, host: NodeId) -> Option<NodeId> {
    let mut first = None;
    visit_owned_jsdoc_tags(tree, host, |tag| {
        if kind_of(tree, tag) == SyntaxKind::JSDocTypeTag {
            first = Some(tag);
            true
        } else {
            false
        }
    });
    first.filter(|&tag| {
        jsdoc_type_expression(tree, tag).is_some_and(|expression| {
            matches!(
                &tree.node(expression).data(),
                NodeData::JSDocTypeExpression(data) if data.r#type.is_some()
            )
        })
    })
}

fn jsdoc_type_expression_type(tree: &impl NodeLookup, expression: NodeId) -> Option<NodeId> {
    match &tree.node(expression).data() {
        NodeData::JSDocTypeExpression(data) => data.r#type,
        _ => None,
    }
}

/// AST-only port of tsc getJSDocReturnTag: the first `@return` tag the
/// host owns, reached through the parser's attachments and the owned
/// comment chain (assignment statement, initializer, property
/// assignment), never only the host's direct attachment.
/// tsc-port: getJSDocReturnTag @6.0.3
/// tsc-hash: 9b02cc14a58da114906e21bbb106c7cf8c0bf85e3555915f43e295c59776dd20
/// tsc-span: _tsc.js:11708-11710
pub fn get_jsdoc_return_tag(tree: &impl NodeLookup, host: NodeId) -> Option<NodeId> {
    let mut first = None;
    visit_owned_jsdoc_tags(tree, host, |tag| {
        if kind_of(tree, tag) == SyntaxKind::JSDocReturnTag {
            first = Some(tag);
            true
        } else {
            false
        }
    });
    first
}

/// AST-only port of tsc getJSDocReturnType: the first owned return tag's
/// type expression decides when it exists; otherwise the callable `@type`
/// tag's return (type literal call signature, function type, JSDoc
/// function type).
/// tsc-port: getJSDocReturnType @6.0.3
/// tsc-hash: 7bcd67792fdeaceeecc2c6ff990b94e0065646e3068932012592c00efafe9eea
/// tsc-span: _tsc.js:11728-11744
pub fn get_jsdoc_return_type(tree: &impl NodeLookup, host: NodeId) -> Option<NodeId> {
    if let Some(expression) =
        get_jsdoc_return_tag(tree, host).and_then(|tag| jsdoc_type_expression(tree, tag))
    {
        return jsdoc_type_expression_type(tree, expression);
    }
    let tag = get_jsdoc_type_tag(tree, host)?;
    let r#type = jsdoc_type_expression(tree, tag)
        .and_then(|expression| jsdoc_type_expression_type(tree, expression))?;
    match &tree.node(r#type).data() {
        NodeData::TypeLiteral(data) => data
            .members
            .and_then(|members| {
                tree.node_array(members).nodes.iter().find_map(|&member| {
                    match &tree.node(member).data() {
                        NodeData::CallSignature(data) => Some(data.r#type),
                        _ => None,
                    }
                })
            })
            .flatten(),
        NodeData::FunctionType(data) => data.r#type,
        NodeData::JSDocFunctionType(data) => data.r#type,
        _ => None,
    }
}

/// AST-only parameter lookup through the function's owned JSDoc tag chain.
/// tsc-port: getJSDocParameterTagsWorker @6.0.3
/// tsc-hash: c4ae77082ed964a051e20d75c5bc3a2241efe281cb9beccbb1491403bb38c5c4
/// tsc-span: _tsc.js:11591-11606
pub fn get_jsdoc_parameter_tags(tree: &impl NodeLookup, parameter: NodeId) -> Vec<NodeId> {
    let NodeData::Parameter(data) = &tree.node(parameter).data() else {
        return Vec::new();
    };
    let (Some(name), Some(parent)) = (data.name, parent_of(tree, parameter)) else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    visit_owned_jsdoc_tags(tree, parent, |tag| {
        if kind_of(tree, tag) == SyntaxKind::JSDocParameterTag {
            tags.push(tag);
        }
        false
    });
    if let NodeData::Identifier(name) = &tree.node(name).data() {
        return tags
            .into_iter()
            .filter(|&tag| {
                let NodeData::JSDocParameterTag(data) = &tree.node(tag).data() else {
                    return false;
                };
                data.name.is_some_and(|tag_name| {
                    matches!(&tree.node(tag_name).data(),
                        NodeData::Identifier(tag_name) if tag_name.escaped_text == name.escaped_text)
                })
            })
            .collect();
    }
    let mut index = 0;
    let found = tsc_syntax::for_each_child(tree, tree.node(parent), |child| {
        if child == parameter {
            return true;
        }
        if kind_of(tree, child) == SyntaxKind::Parameter {
            index += 1;
        }
        false
    });
    found
        .and_then(|_| tags.get(index).copied())
        .into_iter()
        .collect()
}

/// A JavaScript `/** @type {T} */ (expr)`: tsgo's reparser makes the
/// parenthesized expression's operand `expr as T` (reparser.go:382-391).
pub fn is_jsdoc_type_assertion(source: &SourceFile, node: NodeId) -> bool {
    let Some(data) = source.arena.node(node).as_parenthesized_expression() else {
        return false;
    };
    data.expression.is_some_and(|expression| {
        crate::hosted::jsdoc_hosted(source)
            .cast_of(expression)
            .is_some_and(|cast| cast.is_assertion)
    })
}

/// tsrs-native: typed AST projection for tsc's direct declaration `type`
/// property access.
pub fn type_annotation_of(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let node = tree.node(node);
    match node.kind {
        SyntaxKind::FunctionDeclaration
        | SyntaxKind::FunctionExpression
        | SyntaxKind::ArrowFunction
        | SyntaxKind::MethodDeclaration
        | SyntaxKind::GetAccessor
        | SyntaxKind::SetAccessor
        | SyntaxKind::CallSignature
        | SyntaxKind::ConstructSignature
        | SyntaxKind::MethodSignature
        | SyntaxKind::FunctionType
        | SyntaxKind::ConstructorType
        | SyntaxKind::Constructor
        | SyntaxKind::PropertyDeclaration
        | SyntaxKind::PropertySignature
        | SyntaxKind::Parameter
        | SyntaxKind::VariableDeclaration
        | SyntaxKind::IndexSignature
        | SyntaxKind::TypeAssertionExpression => node.type_field(),
        _ => None,
    }
}

/// [`type_annotation_of`] of a node's data.
pub fn type_annotation_of_data(data: &NodeData) -> Option<NodeId> {
    match data {
        NodeData::FunctionDeclaration(data) => data.r#type,
        NodeData::FunctionExpression(data) => data.r#type,
        NodeData::ArrowFunction(data) => data.r#type,
        NodeData::MethodDeclaration(data) => data.r#type,
        NodeData::GetAccessor(data) => data.r#type,
        NodeData::SetAccessor(data) => data.r#type,
        NodeData::CallSignature(data) => data.r#type,
        NodeData::ConstructSignature(data) => data.r#type,
        NodeData::MethodSignature(data) => data.r#type,
        NodeData::FunctionType(data) => data.r#type,
        NodeData::ConstructorType(data) => data.r#type,
        NodeData::Constructor(data) => data.r#type,
        NodeData::PropertyDeclaration(data) => data.r#type,
        NodeData::PropertySignature(data) => data.r#type,
        NodeData::Parameter(data) => data.r#type,
        NodeData::VariableDeclaration(data) => data.r#type,
        NodeData::IndexSignature(data) => data.r#type,
        NodeData::TypeAssertionExpression(data) => data.r#type,
        _ => None,
    }
}

/// tsgo `Node.Type`: the type annotation, or in a JavaScript file the type
/// tsgo reparses from JSDoc (`@type`, `@param`, `@return`).
pub fn type_node_of(source: &SourceFile, node: NodeId) -> Option<NodeId> {
    type_annotation_of(source, node).or_else(|| crate::jsdoc_hosted(source).type_of(node))
}

/// tsgo `printer.getContainingNodeArray`: the list of its parent that holds
/// the node, for the lists tsgo knows (a parameter's, a type parameter's, a
/// template span's, a decorator's, a heritage clause's; a type element's, a
/// constituent's, an element's, a property's, an argument's, a JSX child's,
/// a statement's, a clause's, a member's; a modifier's), if any.
pub fn containing_node_array(tree: &impl NodeLookup, node: NodeId) -> Option<NodeArrayId> {
    let record = tree.node(node);
    let parent = record.parent?;
    let known = match record.kind {
        SyntaxKind::TypeParameter
        | SyntaxKind::Parameter
        | SyntaxKind::TemplateLiteralTypeSpan
        | SyntaxKind::TemplateSpan
        | SyntaxKind::Decorator
        | SyntaxKind::HeritageClause => true,
        kind => {
            matches!(
                tree.node(parent).kind,
                SyntaxKind::TypeLiteral
                    | SyntaxKind::InterfaceDeclaration
                    | SyntaxKind::UnionType
                    | SyntaxKind::IntersectionType
                    | SyntaxKind::ArrayLiteralExpression
                    | SyntaxKind::TupleType
                    | SyntaxKind::NamedImports
                    | SyntaxKind::NamedExports
                    | SyntaxKind::ObjectLiteralExpression
                    | SyntaxKind::JsxAttributes
                    | SyntaxKind::CallExpression
                    | SyntaxKind::NewExpression
                    | SyntaxKind::JsxElement
                    | SyntaxKind::JsxFragment
                    | SyntaxKind::JsxOpeningElement
                    | SyntaxKind::JsxSelfClosingElement
                    | SyntaxKind::Block
                    | SyntaxKind::ModuleBlock
                    | SyntaxKind::CaseClause
                    | SyntaxKind::DefaultClause
                    | SyntaxKind::CaseBlock
                    | SyntaxKind::ClassDeclaration
                    | SyntaxKind::ClassExpression
                    | SyntaxKind::EnumDeclaration
                    | SyntaxKind::SourceFile
            ) || is_modifier_kind(kind)
        }
    };
    if !known {
        return None;
    }
    // Within these parents, tsgo's kind tests pick the list that holds the
    // node.
    let mut containing = None;
    for_each_child_array(tree.node(parent), |list| {
        if tree.node_array(list).nodes.contains(&node) {
            containing = Some(list);
            return true;
        }
        false
    });
    containing
}

/// tsgo `ast.IsModifierKind`.
pub fn is_modifier_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::AbstractKeyword
            | SyntaxKind::AccessorKeyword
            | SyntaxKind::AsyncKeyword
            | SyntaxKind::ConstKeyword
            | SyntaxKind::DeclareKeyword
            | SyntaxKind::DefaultKeyword
            | SyntaxKind::ExportKeyword
            | SyntaxKind::InKeyword
            | SyntaxKind::PublicKeyword
            | SyntaxKind::PrivateKeyword
            | SyntaxKind::ProtectedKeyword
            | SyntaxKind::ReadonlyKeyword
            | SyntaxKind::StaticKeyword
            | SyntaxKind::OutKeyword
            | SyntaxKind::OverrideKeyword
    )
}

/// tsc `node.modifiers` dynamic access: the modifiers array of any kind
/// that can carry one (canHaveModifiers proxy — exactly the generated
/// Data structs with a modifiers field).
#[inline(always)]
pub fn modifiers_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeArrayId> {
    tree.node(id).modifiers_field()
}

/// [`modifiers_of`] of a node's data.
pub fn modifiers_of_data(data: &NodeData) -> Option<NodeArrayId> {
    match data {
        NodeData::ArrowFunction(data) => data.modifiers,
        NodeData::ClassDeclaration(data) => data.modifiers,
        NodeData::ClassExpression(data) => data.modifiers,
        NodeData::ClassStaticBlockDeclaration(data) => data.modifiers,
        NodeData::Constructor(data) => data.modifiers,
        NodeData::ConstructorType(data) => data.modifiers,
        NodeData::EnumDeclaration(data) => data.modifiers,
        NodeData::ExportAssignment(data) => data.modifiers,
        NodeData::ExportDeclaration(data) => data.modifiers,
        NodeData::FunctionDeclaration(data) => data.modifiers,
        NodeData::FunctionExpression(data) => data.modifiers,
        NodeData::FunctionType(data) => data.modifiers,
        NodeData::GetAccessor(data) => data.modifiers,
        NodeData::ImportDeclaration(data) => data.modifiers,
        NodeData::ImportEqualsDeclaration(data) => data.modifiers,
        NodeData::IndexSignature(data) => data.modifiers,
        NodeData::InterfaceDeclaration(data) => data.modifiers,
        NodeData::MethodDeclaration(data) => data.modifiers,
        NodeData::MethodSignature(data) => data.modifiers,
        NodeData::MissingDeclaration(data) => data.modifiers,
        NodeData::ModuleDeclaration(data) => data.modifiers,
        NodeData::NamespaceExportDeclaration(data) => data.modifiers,
        NodeData::Parameter(data) => data.modifiers,
        NodeData::PropertyAssignment(data) => data.modifiers,
        NodeData::PropertyDeclaration(data) => data.modifiers,
        NodeData::PropertySignature(data) => data.modifiers,
        NodeData::SetAccessor(data) => data.modifiers,
        NodeData::ShorthandPropertyAssignment(data) => data.modifiers,
        NodeData::TypeAliasDeclaration(data) => data.modifiers,
        NodeData::TypeParameter(data) => data.modifiers,
        NodeData::VariableStatement(data) => data.modifiers,
        _ => None,
    }
}

pub use tsc_syntax::utilities::modifier_to_flag;

/// tsgo `ModifierList.ModifierFlags`: the flags `ast.ModifiersToFlags`
/// computes, which every array keeps from its allocation.
#[inline]
pub fn modifiers_to_flags(tree: &impl NodeLookup, modifiers: Option<NodeArrayId>) -> ModifierFlags {
    match modifiers {
        Some(modifiers) => {
            let flags = tree.node_array(modifiers).modifier_flags;
            debug_assert_eq!(flags, {
                let mut written = ModifierFlags::NONE;
                for &modifier in tree.node_array(modifiers).nodes {
                    written |= modifier_to_flag(tree.node(modifier).kind);
                }
                written
            });
            flags
        }
        None => ModifierFlags::NONE,
    }
}

/// tsc-port: getSyntacticModifierFlagsNoCache @6.0.3
/// tsc-hash: 1b7cb8845b02b8a88b15a70b861ff5cfa0e1959d0f056d0316c204da7dcf7644
/// tsc-span: _tsc.js:17019-17025
///
/// Bit 4096 on an Identifier is tsc's repurposed
/// IdentifierIsInJSDocNamespace flag.
pub fn get_syntactic_modifier_flags_no_cache(tree: &impl NodeLookup, id: NodeId) -> ModifierFlags {
    let mut flags = modifiers_to_flags(tree, modifiers_of(tree, id));
    let node_flags = node_flags(tree, id);
    if node_flags.intersects(NodeFlags::NESTED_NAMESPACE)
        || kind_of(tree, id) == SyntaxKind::Identifier
            && node_flags.intersects(NodeFlags::IDENTIFIER_IS_IN_JS_DOC_NAMESPACE)
    {
        flags |= ModifierFlags::EXPORT;
    }
    flags
}

/// tsc getSyntacticModifierFlags: the modifierFlagsCache is a pure
/// memoization — recompute instead.
#[inline(always)]
pub fn get_syntactic_modifier_flags(tree: &impl NodeLookup, id: NodeId) -> ModifierFlags {
    let kind = kind_of(tree, id);
    if kind as u16 >= SyntaxKind::FirstToken as u16 && kind as u16 <= SyntaxKind::LastToken as u16 {
        return ModifierFlags::NONE;
    }
    get_syntactic_modifier_flags_no_cache(tree, id)
}

/// tsc-port: hasSyntacticModifier @6.0.3
/// tsc-hash: 7dd8709f25333f4dd5745735d9a1e5b97b6b1a5b056f1f34bd9c06517a93112a
/// tsc-span: _tsc.js:16931-16933
pub fn has_syntactic_modifier(tree: &impl NodeLookup, id: NodeId, flags: ModifierFlags) -> bool {
    get_syntactic_modifier_flags(tree, id).intersects(flags)
}

/// tsc-port: walkUpBindingElementsAndPatterns @6.0.3
/// tsc-hash: 7c894ff81a7f38a64b44750d844db8129770e2a52a31216617f0a1f7b1ef68a2
/// tsc-span: _tsc.js:11315-11321
pub fn walk_up_binding_elements_and_patterns(
    tree: &impl NodeLookup,
    binding: NodeId,
) -> Option<NodeId> {
    let mut node = parent_of(tree, binding)?;
    while let Some(parent) = parent_of(tree, node) {
        if kind_of(tree, parent) == SyntaxKind::BindingElement {
            node = parent_of(tree, parent)?;
        } else {
            break;
        }
    }
    parent_of(tree, node)
}

/// tsc-port: getCombinedFlags @6.0.3
/// tsc-hash: a6c964170d4df0cc4be460454fb5933c6f1dd557cd9cdca86648e2ba4b17b44b
/// tsc-span: _tsc.js:11322-11338
fn get_combined_flags<T: NodeLookup>(
    source: &T,
    id: NodeId,
    get_flags: impl Fn(&T, NodeId) -> ModifierFlags,
) -> ModifierFlags {
    let mut node = Some(id);
    if kind_of(source, id) == SyntaxKind::BindingElement {
        node = walk_up_binding_elements_and_patterns(source, id);
    }
    let Some(mut current) = node else {
        return ModifierFlags::NONE;
    };
    let mut flags = get_flags(source, current);
    if kind_of(source, current) == SyntaxKind::VariableDeclaration {
        match parent_of(source, current) {
            Some(parent) => current = parent,
            None => return flags,
        }
    }
    if kind_of(source, current) == SyntaxKind::VariableDeclarationList {
        flags |= get_flags(source, current);
        match parent_of(source, current) {
            Some(parent) => current = parent,
            None => return flags,
        }
    }
    if kind_of(source, current) == SyntaxKind::VariableStatement {
        flags |= get_flags(source, current);
    }
    flags
}

/// tsc getJSDocModifierFlagsNoCache (_tsc.js 16983-17015) for
/// `@deprecated`, and the modifiers tsgo's reparser hosts from the
/// `@public`, `@private`, `@protected`, `@readonly` and `@override` tags of a
/// JavaScript member, constructor or binary expression (reparser.go:525-566).
pub fn get_jsdoc_modifier_flags_no_cache(source: &SourceFile, id: NodeId) -> ModifierFlags {
    if parent_of(source, id).is_none() || kind_of(source, id) == SyntaxKind::Parameter {
        return ModifierFlags::NONE;
    }
    let mut flags = ModifierFlags::NONE;
    for &tag in crate::hosted::jsdoc_hosted(source).modifier_tags_of(id) {
        flags |= match kind_of(source, tag) {
            SyntaxKind::JSDocPublicTag => ModifierFlags::PUBLIC,
            SyntaxKind::JSDocPrivateTag => ModifierFlags::PRIVATE,
            SyntaxKind::JSDocProtectedTag => ModifierFlags::PROTECTED,
            SyntaxKind::JSDocReadonlyTag => ModifierFlags::READONLY,
            SyntaxKind::JSDocOverrideTag => ModifierFlags::OVERRIDE,
            _ => ModifierFlags::NONE,
        };
    }
    // tsgo has no modifier flag from a `@deprecated` tag: deprecation is the
    // JSDoc host's node flag (IsDeprecatedDeclarationWithCachedFlags), so a
    // declaration that is not the host — a `this.x = …` assignment under its
    // statement's comment — is not deprecated (webpack's
    // `compilationDependencies` completion carried the deprecated tag).
    flags
}

/// tsc getEffectiveModifierFlags (getModifierFlagsWorker with includeJSDoc,
/// _tsc.js 16964-16985): JSDoc modifiers count in JavaScript files only
/// (tsgo: the reparser's hosted modifier tags; `@deprecated` is no modifier).
pub fn get_effective_modifier_flags(source: &SourceFile, id: NodeId) -> ModifierFlags {
    let syntactic = get_syntactic_modifier_flags(source, id);
    if node_flags(source, source.root).intersects(NodeFlags::JAVA_SCRIPT_FILE) {
        syntactic | get_jsdoc_modifier_flags_no_cache(source, id)
    } else {
        syntactic
    }
}

/// tsc getCombinedModifierFlags via getEffectiveModifierFlags.
pub fn get_combined_modifier_flags(source: &SourceFile, id: NodeId) -> ModifierFlags {
    get_combined_flags(source, id, get_effective_modifier_flags)
}

/// getCombinedModifierFlags of a node outside JavaScript files, whose
/// effective modifiers are its syntactic ones: no file is needed.
pub fn get_combined_syntactic_modifier_flags(tree: &impl NodeLookup, id: NodeId) -> ModifierFlags {
    get_combined_flags(tree, id, |tree, id| get_syntactic_modifier_flags(tree, id))
}

/// tsc `declaration.name` dynamic access: the name field of any kind
/// that has one (the getNonAssignedNameOfDeclaration default arm).
#[inline(always)]
pub fn name_field_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    let node = tree.node(id);
    match node.kind {
        // The JSDoc link and name-reference kinds keep their `name` out of
        // this projection.
        SyntaxKind::JSDocLink
        | SyntaxKind::JSDocLinkCode
        | SyntaxKind::JSDocLinkPlain
        | SyntaxKind::JSDocNameReference
        | SyntaxKind::JSDocSeeTag => None,
        _ => node.name_field(),
    }
}

/// tsgo `ast.IsDeclaration`: the kinds whose nodes carry declaration data
/// in tsgo's tree (ast_generated.go), more than tsc's declarations (a call
/// or binary expression, an object literal, a type literal; no JSDoc tag),
/// a type parameter only with a parent.
pub fn is_declaration_node(tree: &impl NodeLookup, node: NodeId) -> bool {
    match kind_of(tree, node) {
        SyntaxKind::TypeParameter => parent_of(tree, node).is_some(),
        SyntaxKind::ArrowFunction
        | SyntaxKind::BinaryExpression
        | SyntaxKind::BindingElement
        | SyntaxKind::CallExpression
        | SyntaxKind::CallSignature
        | SyntaxKind::ClassDeclaration
        | SyntaxKind::ClassExpression
        | SyntaxKind::ClassStaticBlockDeclaration
        | SyntaxKind::Constructor
        | SyntaxKind::ConstructSignature
        | SyntaxKind::ConstructorType
        | SyntaxKind::EnumDeclaration
        | SyntaxKind::EnumMember
        | SyntaxKind::ExportAssignment
        | SyntaxKind::ExportDeclaration
        | SyntaxKind::ExportSpecifier
        | SyntaxKind::FunctionDeclaration
        | SyntaxKind::FunctionExpression
        | SyntaxKind::FunctionType
        | SyntaxKind::GetAccessor
        | SyntaxKind::ImportClause
        | SyntaxKind::ImportDeclaration
        | SyntaxKind::ImportEqualsDeclaration
        | SyntaxKind::ImportSpecifier
        | SyntaxKind::IndexSignature
        | SyntaxKind::InterfaceDeclaration
        | SyntaxKind::JSDocSignature
        | SyntaxKind::JSDocTypeLiteral
        | SyntaxKind::JsxAttribute
        | SyntaxKind::JsxAttributes
        | SyntaxKind::JsxSpreadAttribute
        | SyntaxKind::MappedType
        | SyntaxKind::MethodDeclaration
        | SyntaxKind::MethodSignature
        | SyntaxKind::MissingDeclaration
        | SyntaxKind::ModuleDeclaration
        | SyntaxKind::NamedTupleMember
        | SyntaxKind::NamespaceExport
        | SyntaxKind::NamespaceExportDeclaration
        | SyntaxKind::NamespaceImport
        | SyntaxKind::NoSubstitutionTemplateLiteral
        | SyntaxKind::NotEmittedTypeElement
        | SyntaxKind::ObjectLiteralExpression
        | SyntaxKind::Parameter
        | SyntaxKind::PropertyAssignment
        | SyntaxKind::PropertyDeclaration
        | SyntaxKind::PropertySignature
        | SyntaxKind::SemicolonClassElement
        | SyntaxKind::SetAccessor
        | SyntaxKind::ShorthandPropertyAssignment
        | SyntaxKind::SourceFile
        | SyntaxKind::SpreadAssignment
        | SyntaxKind::TypeAliasDeclaration
        | SyntaxKind::TypeLiteral
        | SyntaxKind::VariableDeclaration => true,
        _ => false,
    }
}

/// tsgo `ast.IsDeclaration` over a symbol's declaration in tsc-rs's tree:
/// [`is_declaration_node`], and the JSDoc tags tsc-rs binds where tsgo binds
/// their reparsed declarations (a `@typedef`'s or `@callback`'s type alias,
/// a `@property`'s property signature).
pub fn is_symbol_declaration(tree: &impl NodeLookup, node: NodeId) -> bool {
    is_declaration_node(tree, node)
        || matches!(
            kind_of(tree, node),
            SyntaxKind::JSDocTypedefTag
                | SyntaxKind::JSDocCallbackTag
                | SyntaxKind::JSDocPropertyTag
        )
}

/// tsc isDeclaration/isDeclarationKind (_tsc.js 12455-12469).
pub fn is_declaration(tree: &impl NodeLookup, node: NodeId) -> bool {
    let kind = kind_of(tree, node);
    if kind == SyntaxKind::TypeParameter {
        return parent_of(tree, node)
            .is_some_and(|parent| kind_of(tree, parent) != SyntaxKind::JSDocTemplateTag)
            || node_flags(tree, node).intersects(NodeFlags::JAVA_SCRIPT_FILE);
    }
    matches!(
        kind,
        SyntaxKind::ArrowFunction
            | SyntaxKind::BindingElement
            | SyntaxKind::ClassDeclaration
            | SyntaxKind::ClassExpression
            | SyntaxKind::ClassStaticBlockDeclaration
            | SyntaxKind::Constructor
            | SyntaxKind::EnumDeclaration
            | SyntaxKind::EnumMember
            | SyntaxKind::ExportSpecifier
            | SyntaxKind::FunctionDeclaration
            | SyntaxKind::FunctionExpression
            | SyntaxKind::GetAccessor
            | SyntaxKind::ImportClause
            | SyntaxKind::ImportEqualsDeclaration
            | SyntaxKind::ImportSpecifier
            | SyntaxKind::InterfaceDeclaration
            | SyntaxKind::JsxAttribute
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::MethodSignature
            | SyntaxKind::ModuleDeclaration
            | SyntaxKind::NamespaceExportDeclaration
            | SyntaxKind::NamespaceImport
            | SyntaxKind::NamespaceExport
            | SyntaxKind::Parameter
            | SyntaxKind::PropertyAssignment
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::PropertySignature
            | SyntaxKind::SetAccessor
            | SyntaxKind::ShorthandPropertyAssignment
            | SyntaxKind::TypeAliasDeclaration
            | SyntaxKind::VariableDeclaration
            | SyntaxKind::JSDocTypedefTag
            | SyntaxKind::JSDocCallbackTag
            | SyntaxKind::JSDocPropertyTag
            | SyntaxKind::NamedTupleMember
    )
}

/// tsc-port: getNonAssignedNameOfDeclaration @6.0.3
/// tsc-hash: 382ebe3aca3c5b65c264f1177b6f9ed47454cdc918c228f8469456fb504d617b
/// tsc-span: _tsc.js:11517-11561
///
/// JS assignment declarations reuse the binder's authoritative
/// assignment-kind classifier. This became a checker prerequisite when
/// M7 activated unused-local diagnostics for function owners.
pub fn get_non_assigned_name_of_declaration(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    match kind_of(tree, id) {
        // An identifier names no declaration (tsgo has no case for one), but
        // two stand for tsgo's reparsed declarations:
        SyntaxKind::Identifier => {
            let tag = parent_of(tree, id)?;
            match kind_of(tree, tag) {
                // the tag name of a reparsed `@overload` declares the overload
                // declaration, whose name is a clone of its host's;
                SyntaxKind::JSDocOverloadTag => crate::hosted::reparsed_overload_host(tree, tag)
                    .and_then(|host| name_field_of(tree, host)),
                // the identifier over a `@this` tag is the `this` parameter,
                // with its synthesized (zero-width) name.
                SyntaxKind::JSDocThisTag => Some(id),
                _ => None,
            }
        }
        SyntaxKind::JSDocPropertyTag | SyntaxKind::JSDocParameterTag => {
            let name = name_field_of(tree, id)?;
            match &tree.node(name).data() {
                NodeData::QualifiedName(data) => data.right,
                _ => Some(name),
            }
        }
        SyntaxKind::CallExpression | SyntaxKind::BinaryExpression => {
            crate::assignment::get_assignment_declaration_name(tree, id)
        }
        SyntaxKind::JSDocTypedefTag => name_field_of(tree, id),
        // The `this` parameter tsgo reparses from a JSDoc signature's `@this`
        // is named by an identifier over the tag (reparser.go:168-176).
        SyntaxKind::JSDocThisTag => Some(id),
        SyntaxKind::ExportAssignment => match &tree.node(id).data() {
            NodeData::ExportAssignment(data) => data
                .expression
                .filter(|&expression| kind_of(tree, expression) == SyntaxKind::Identifier),
            _ => None,
        },
        SyntaxKind::ElementAccessExpression => {
            crate::assignment::is_bindable_static_element_access_expression(tree, id, false)
                .then(|| {
                    crate::assignment::get_element_or_property_access_argument_expression_or_name(
                        tree, id,
                    )
                })
                .flatten()
        }
        _ => name_field_of(tree, id),
    }
}

/// tsgo-port: GetAssignedName @7.1 (ast/utilities.go:1541-1572): the
/// name a function or class expression is assigned to (a property
/// assignment's or binding element's name, an assignment's identifier,
/// property name or literal element argument, a variable's identifier).
pub fn get_assigned_name(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    let parent = parent_of(tree, id)?;
    match &tree.node(parent).data() {
        NodeData::PropertyAssignment(data) => data.name,
        NodeData::BindingElement(data) => data.name,
        NodeData::BinaryExpression(data) => {
            if data.right == Some(id) {
                let left = data.left?;
                if kind_of(tree, left) == SyntaxKind::Identifier {
                    return Some(left);
                }
                // tsgo 7.1 `GetAssignedName`: a property access's name, or an
                // element access's literal argument (none for another).
                match &tree.node(left).data() {
                    NodeData::PropertyAccessExpression(access) => return access.name,
                    NodeData::ElementAccessExpression(access) => {
                        let argument = skip_parentheses(tree, access.argument_expression?);
                        return is_string_or_numeric_literal_like(tree, argument)
                            .then_some(argument);
                    }
                    _ => {}
                }
            }
            None
        }
        NodeData::VariableDeclaration(data) => data
            .name
            .filter(|&name| kind_of(tree, name) == SyntaxKind::Identifier),
        _ => None,
    }
}

/// tsc-port: getNameOfDeclaration @6.0.3
/// tsc-hash: 5d3aafbdab871f0fe6f088a4904cd11e6b44e467e0cca8ad0c215b3f899b570b
/// tsc-span: _tsc.js:11562-11565
#[inline(always)]
pub fn get_name_of_declaration(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    get_non_assigned_name_of_declaration(tree, id).or_else(|| match kind_of(tree, id) {
        SyntaxKind::FunctionExpression
        | SyntaxKind::ArrowFunction
        | SyntaxKind::ClassExpression => get_assigned_name(tree, id),
        _ => None,
    })
}

/// tsc-port: nodeIsMissing @6.0.3
/// tsc-hash: 36954b70e1f42b497b6ff78e99e881c951ebfa5bd2d1341256d28a4a78a645ea
/// tsc-span: _tsc.js:12910-12915
pub fn node_is_missing(tree: &impl NodeLookup, id: Option<NodeId>) -> bool {
    let Some(id) = id else { return true };
    let node = tree.node(id);
    node.pos == node.end && node.kind != SyntaxKind::EndOfFileToken
}

/// tsc moduleExportNameIsDefault (_tsc.js 13032).
pub fn module_export_name_is_default(tree: &impl NodeLookup, name: NodeId) -> bool {
    let binding_node = tree.node(name);
    match binding_node.kind {
        SyntaxKind::StringLiteral => {
            let data = binding_node
                .as_string_literal()
                .expect("selected payload kind");
            tree.text(data.text) == b"default"
        }
        SyntaxKind::Identifier => {
            let data = binding_node.as_identifier().expect("selected payload kind");
            data.escaped_text == "default"
        }
        _ => false,
    }
}

/// tsc isAmbientModule (_tsc.js 13713).
pub fn is_ambient_module(tree: &impl NodeLookup, id: NodeId) -> bool {
    let binding_node = tree.node(id);
    match binding_node.kind {
        SyntaxKind::ModuleDeclaration => {
            let data = binding_node
                .as_module_declaration()
                .expect("selected payload kind");
            match data.name {
                Some(name) => {
                    kind_of(tree, name) == SyntaxKind::StringLiteral
                        || is_global_scope_augmentation(tree, id)
                }
                None => is_global_scope_augmentation(tree, id),
            }
        }
        _ => false,
    }
}

/// tsc isGlobalScopeAugmentation (_tsc.js 13734).
pub fn is_global_scope_augmentation(tree: &impl NodeLookup, id: NodeId) -> bool {
    node_flags(tree, id).intersects(NodeFlags::GLOBAL_AUGMENTATION)
}

/// tsc skipParentheses with OuterExpressionKinds.Parentheses: only
/// ParenthesizedExpression unwraps (JSDocTypeAssertion is JS-only).
fn skip_parentheses(tree: &impl NodeLookup, mut id: NodeId) -> NodeId {
    while let NodeData::ParenthesizedExpression(data) = &tree.node(id).data() {
        match data.expression {
            Some(expression) => id = expression,
            None => break,
        }
    }
    id
}

/// tsc isStringOrNumericLiteralLike (_tsc.js 15844).
pub fn is_string_or_numeric_literal_like(tree: &impl NodeLookup, id: NodeId) -> bool {
    matches!(
        kind_of(tree, id),
        SyntaxKind::StringLiteral
            | SyntaxKind::NoSubstitutionTemplateLiteral
            | SyntaxKind::NumericLiteral
    )
}

/// tsc isSignedNumericLiteral (_tsc.js 15847).
pub fn is_signed_numeric_literal(tree: &impl NodeLookup, id: NodeId) -> bool {
    let binding_node = tree.node(id);
    match binding_node.kind {
        SyntaxKind::PrefixUnaryExpression => {
            let data = binding_node
                .as_prefix_unary_expression()
                .expect("selected payload kind");

            matches!(
                data.operator,
                SyntaxKind::PlusToken | SyntaxKind::MinusToken
            ) && data
                .operand
                .is_some_and(|operand| kind_of(tree, operand) == SyntaxKind::NumericLiteral)
        }
        _ => false,
    }
}

/// tsc-port: hasDynamicName @6.0.3
/// tsc-hash: d126787bc1b36621098ed5255c26d1e27abe5bf6dbc55570657aa03f95a588bb
/// tsc-span: _tsc.js:15850-15853
pub fn has_dynamic_name(tree: &impl NodeLookup, declaration: NodeId) -> bool {
    match get_name_of_declaration(tree, declaration) {
        Some(name) => is_dynamic_name(tree, name),
        None => false,
    }
}

/// tsc-port: isDynamicName @6.0.3
/// tsc-hash: 7014a94f7e8ee40358469f32712ba44f9dadcab04d99dc7e54a8965ea989c1cb
/// tsc-span: _tsc.js:15854-15861
pub fn is_dynamic_name(tree: &impl NodeLookup, name: NodeId) -> bool {
    let expr = {
        let binding_node = tree.node(name);
        match binding_node.kind {
            SyntaxKind::ComputedPropertyName => {
                let data = binding_node
                    .as_computed_property_name()
                    .expect("selected payload kind");
                data.expression
            }
            SyntaxKind::ElementAccessExpression => {
                let data = binding_node
                    .as_element_access_expression()
                    .expect("selected payload kind");
                data.argument_expression
                    .map(|argument| skip_parentheses(tree, argument))
            }
            _ => return false,
        }
    };
    let Some(expr) = expr else { return false };
    !is_string_or_numeric_literal_like(tree, expr) && !is_signed_numeric_literal(tree, expr)
}

/// tsc isPropertyNameLiteral (_tsc.js 15888).
pub fn is_property_name_literal(tree: &impl NodeLookup, id: NodeId) -> bool {
    matches!(
        kind_of(tree, id),
        SyntaxKind::Identifier
            | SyntaxKind::StringLiteral
            | SyntaxKind::NoSubstitutionTemplateLiteral
            | SyntaxKind::NumericLiteral
    )
}

/// The `text` payload of literal-like name nodes.
pub fn literal_text_of(tree: &impl NodeLookup, id: NodeId) -> Option<JsStr<'_>> {
    let binding_node = tree.node(id);
    match binding_node.kind {
        SyntaxKind::StringLiteral => {
            let data = binding_node
                .as_string_literal()
                .expect("selected payload kind");
            Some(tree.text_js(data.text))
        }
        SyntaxKind::NumericLiteral => {
            let data = binding_node
                .as_numeric_literal()
                .expect("selected payload kind");
            Some(tree.text_js(data.text))
        }
        SyntaxKind::BigIntLiteral => {
            let data = binding_node
                .as_big_int_literal()
                .expect("selected payload kind");
            Some(tree.text_js(data.text))
        }
        SyntaxKind::NoSubstitutionTemplateLiteral => {
            let data = binding_node
                .as_no_substitution_template_literal()
                .expect("selected payload kind");
            Some(tree.text_js(data.text))
        }
        SyntaxKind::Identifier => {
            let data = binding_node.as_identifier().expect("selected payload kind");
            Some(JsStr::from_str(data.text()))
        }
        SyntaxKind::PrivateIdentifier => {
            let data = binding_node
                .as_private_identifier()
                .expect("selected payload kind");
            Some(JsStr::from_str(data.text()))
        }
        _ => None,
    }
}

/// tsc idText: unescapeLeadingUnderscores(node.escapedText).
pub fn id_text(tree: &impl NodeLookup, id: NodeId) -> Option<&str> {
    let binding_node = tree.node(id);
    match binding_node.kind {
        SyntaxKind::Identifier => {
            let data = binding_node.as_identifier().expect("selected payload kind");
            Some(data.text())
        }
        SyntaxKind::PrivateIdentifier => {
            let data = binding_node
                .as_private_identifier()
                .expect("selected payload kind");
            Some(data.text())
        }
        _ => None,
    }
}

/// tsc getTextOfIdentifierOrLiteral (_tsc.js 15899).
pub fn get_text_of_identifier_or_literal(tree: &impl NodeLookup, id: NodeId) -> Option<JsString> {
    if let Some(text) = id_text(tree, id) {
        return Some(text.into());
    }
    if let NodeData::JsxNamespacedName(_) = &tree.node(id).data() {
        return get_text_of_jsx_namespaced_name(tree, id).map(Into::into);
    }
    literal_text_of(tree, id).map(JsStr::to_owned)
}

/// tsc getEscapedTextOfIdentifierOrLiteral (_tsc.js 15902).
#[inline(always)]
pub fn get_escaped_text_of_identifier_or_literal(
    tree: &impl NodeLookup,
    id: NodeId,
) -> Option<EscapedName> {
    let binding_node = tree.node(id);
    match binding_node.kind {
        SyntaxKind::Identifier => {
            let data = binding_node.as_identifier().expect("selected payload kind");
            Some(data.escaped_text)
        }
        SyntaxKind::PrivateIdentifier => {
            let data = binding_node
                .as_private_identifier()
                .expect("selected payload kind");
            Some(data.escaped_text)
        }
        SyntaxKind::JsxNamespacedName => get_escaped_text_of_jsx_namespaced_name(tree, id),
        _ => literal_text_of(tree, id).map(escape_leading_underscores),
    }
}

/// tsc getEscapedTextOfJsxNamespacedName (_tsc.js 19342):
/// `${namespace.escapedText}:${idText(name)}`.
pub fn get_escaped_text_of_jsx_namespaced_name(
    tree: &impl NodeLookup,
    id: NodeId,
) -> Option<EscapedName> {
    let NodeData::JsxNamespacedName(data) = &tree.node(id).data() else {
        return None;
    };
    let namespace = data.namespace?;
    let name = data.name?;
    let NodeData::Identifier(namespace_data) = &tree.node(namespace).data() else {
        return None;
    };
    Some(EscapedName::from_identifier_escaped_text(&format!(
        "{}:{}",
        namespace_data.escaped_text,
        id_text(tree, name)?
    )))
}

/// tsgo `JsxNamespacedName.Text()`: `namespace:name`.
pub fn get_text_of_jsx_namespaced_name(tree: &impl NodeLookup, id: NodeId) -> Option<String> {
    let NodeData::JsxNamespacedName(data) = &tree.node(id).data() else {
        return None;
    };
    Some(format!(
        "{}:{}",
        id_text(tree, data.namespace?)?,
        id_text(tree, data.name?)?
    ))
}

/// The heritage clauses of a class or interface declaration.
fn heritage_clauses_of(tree: &impl NodeLookup, node: NodeId) -> &[NodeId] {
    let clauses = {
        let binding_node = tree.node(node);
        match binding_node.kind {
            SyntaxKind::ClassDeclaration => {
                let data = binding_node
                    .as_class_declaration()
                    .expect("selected payload kind");
                data.heritage_clauses
            }
            SyntaxKind::ClassExpression => {
                let data = binding_node
                    .as_class_expression()
                    .expect("selected payload kind");
                data.heritage_clauses
            }
            SyntaxKind::InterfaceDeclaration => {
                let data = binding_node
                    .as_interface_declaration()
                    .expect("selected payload kind");
                data.heritage_clauses
            }
            _ => None,
        }
    };
    clauses
        .map(|clauses| tree.node_array(clauses).nodes)
        .unwrap_or_default()
}

/// The types of a declaration's first heritage clause with `token`.
fn heritage_clause_types(tree: &impl NodeLookup, node: NodeId, token: SyntaxKind) -> &[NodeId] {
    heritage_clauses_of(tree, node)
        .iter()
        .find_map(|&clause| match &tree.node(clause).data() {
            NodeData::HeritageClause(data) if data.token == token => Some(
                data.types
                    .map(|types| tree.node_array(types).nodes)
                    .unwrap_or_default(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

/// tsgo `ast.GetClassExtendsHeritageElement`: the first type of a class's
/// `extends` clause.
pub fn get_class_extends_heritage_element(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    heritage_clause_types(tree, node, SyntaxKind::ExtendsKeyword)
        .first()
        .copied()
}

/// tsgo `ast.GetImplementsHeritageClauseElements`: the types of a class's
/// `implements` clause.
pub fn get_implements_heritage_clause_elements(
    tree: &impl NodeLookup,
    node: NodeId,
) -> Vec<NodeId> {
    heritage_clause_types(tree, node, SyntaxKind::ImplementsKeyword).to_vec()
}

/// tsgo `ast.ForEachReturnStatement` (ast/utilities.go:1157-1171): the
/// return statements of a body (not of nested functions) in source order,
/// stopping when the visitor answers true.
pub fn for_each_return_statement(
    tree: &impl NodeLookup,
    body: NodeId,
    visitor: &mut dyn FnMut(NodeId) -> bool,
) -> bool {
    match tree.node(body).kind {
        SyntaxKind::ReturnStatement => visitor(body),
        SyntaxKind::CaseBlock
        | SyntaxKind::Block
        | SyntaxKind::IfStatement
        | SyntaxKind::DoStatement
        | SyntaxKind::WhileStatement
        | SyntaxKind::ForStatement
        | SyntaxKind::ForInStatement
        | SyntaxKind::ForOfStatement
        | SyntaxKind::WithStatement
        | SyntaxKind::SwitchStatement
        | SyntaxKind::CaseClause
        | SyntaxKind::DefaultClause
        | SyntaxKind::LabeledStatement
        | SyntaxKind::TryStatement
        | SyntaxKind::CatchClause => {
            // The tree is immutably borrowed throughout the walk. Visit in
            // the same source order directly, as tsgo does, without building
            // a child vector for every block and control-flow statement.
            tsc_syntax::for_each_child(tree, tree.node(body), |child| {
                for_each_return_statement(tree, child, visitor)
            })
            .is_some()
        }
        _ => false,
    }
}

/// tsgo `getAllSuperTypeNodes` (ls/utilities.go): an interface's extended
/// types, a class's extended type and implemented types.
pub fn get_all_super_type_nodes(source: &SourceFile, node: NodeId) -> Vec<NodeId> {
    match source.arena.node(node).kind {
        SyntaxKind::InterfaceDeclaration => {
            heritage_clause_types(source, node, SyntaxKind::ExtendsKeyword).to_vec()
        }
        SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression => {
            let mut nodes: Vec<NodeId> = get_class_extends_heritage_element(source, node)
                .into_iter()
                .collect();
            nodes.extend(get_implements_heritage_clause_elements(source, node));
            // tsgo's reparser appends a JavaScript class's `@implements`
            // types to its implements clause (reparser.go:567-592).
            if source.is_source_file_js() {
                nodes.extend(
                    crate::hosted::jsdoc_hosted(source)
                        .implements_tags_of(node)
                        .iter()
                        .filter_map(|&tag| match &source.arena.node(tag).data() {
                            NodeData::JSDocImplementsTag(data) => data.class,
                            _ => None,
                        }),
                );
            }
            nodes
        }
        _ => Vec::new(),
    }
}

/// tsgo `ast.IsThisParameter`: a parameter named `this`.
pub fn is_this_parameter(tree: &impl NodeLookup, parameter: NodeId) -> bool {
    let NodeData::Parameter(data) = &tree.node(parameter).data() else {
        return false;
    };
    data.name.is_some_and(|name| match &tree.node(name).data() {
        NodeData::Identifier(identifier) => identifier.text() == "this",
        _ => tree.node(name).kind == SyntaxKind::ThisKeyword,
    })
}

/// tsgo `checker.GetSetAccessorValueParameter`: a set accessor's parameter
/// after its `this` parameter, if any.
pub fn get_set_accessor_value_parameter(
    tree: &impl NodeLookup,
    accessor: NodeId,
) -> Option<NodeId> {
    let NodeData::SetAccessor(data) = &tree.node(accessor).data() else {
        return None;
    };
    let parameters = data
        .parameters
        .map(|parameters| tree.node_array(parameters).nodes)
        .unwrap_or_default();
    let has_this = parameters.len() == 2 && is_this_parameter(tree, parameters[0]);
    parameters.get(usize::from(has_this)).copied()
}

/// tsc getContainingClass (_tsc.js 14441): nearest ClassDeclaration or
/// ClassExpression strictly above the node.
pub fn get_containing_class(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    let mut current = parent_of(tree, id);
    while let Some(node) = current {
        if matches!(
            kind_of(tree, node),
            SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
        ) {
            return Some(node);
        }
        current = parent_of(tree, node);
    }
    None
}

/// tsc declarationNameToString (_tsc.js 13854): missing names print
/// "(Missing)", everything else its trivia-skipped source text (tsgo
/// GetTextOfNodeFromSourceText: a JSDoc type's lines without their leading
/// `*`).
pub fn declaration_name_to_string(source: &SourceFile, name: Option<NodeId>) -> String {
    match name {
        None => "(Missing)".to_owned(),
        Some(name) => {
            let node = source.arena.node(name);
            if node.end == node.pos {
                return "(Missing)".to_owned();
            }
            let start = tsc_syntax::skip_trivia(source.text(), node.pos as usize);
            let text = &source.text()[start..node.end as usize];
            if is_jsdoc_type_expression_or_child(source, name) {
                normalize_jsdoc_type_source_text(text)
            } else {
                text.to_owned()
            }
        }
    }
}

/// tsgo-port: isJSDocTypeExpressionOrChild @7.1 (scanner/utilities.go:26-39).
/// A JSDoc signature's `@this` tag stands for the identifier tsgo reparses
/// under the signature's function type.
fn is_jsdoc_type_expression_or_child(tree: &impl NodeLookup, node: NodeId) -> bool {
    if kind_of(tree, node) == SyntaxKind::JSDocTypeExpression {
        return true;
    }
    if !node_flags(tree, node).intersects(NodeFlags::JS_DOC) {
        return false;
    }
    if kind_of(tree, node) == SyntaxKind::JSDocThisTag
        && parent_of(tree, node)
            .is_some_and(|parent| kind_of(tree, parent) == SyntaxKind::JSDocSignature)
    {
        return true;
    }
    let mut current = Some(node);
    while let Some(node) = current {
        let kind = kind_of(tree, node);
        if (kind >= SyntaxKind::TypePredicate && kind <= SyntaxKind::ImportType)
            || matches!(
                kind,
                SyntaxKind::AnyKeyword
                    | SyntaxKind::UnknownKeyword
                    | SyntaxKind::NumberKeyword
                    | SyntaxKind::BigIntKeyword
                    | SyntaxKind::ObjectKeyword
                    | SyntaxKind::BooleanKeyword
                    | SyntaxKind::StringKeyword
                    | SyntaxKind::SymbolKeyword
                    | SyntaxKind::VoidKeyword
                    | SyntaxKind::UndefinedKeyword
                    | SyntaxKind::NeverKeyword
                    | SyntaxKind::IntrinsicKeyword
                    | SyntaxKind::ExpressionWithTypeArguments
                    | SyntaxKind::JSDocAllType
                    | SyntaxKind::JSDocNullableType
                    | SyntaxKind::JSDocNonNullableType
                    | SyntaxKind::JSDocOptionalType
                    | SyntaxKind::JSDocVariadicType
            )
        {
            return true;
        }
        current = parent_of(tree, node);
    }
    false
}

/// tsgo-port: normalizeJSDocTypeSourceText @7.1 (scanner/utilities.go:41-70):
/// each line without its line break and its leading whitespace and `*`,
/// joined by `\n`.
fn normalize_jsdoc_type_source_text(text: &str) -> String {
    fn strip_leading_jsdoc_comment(line: &str) -> &str {
        let line = line.trim_start_matches(is_white_space_like);
        let line = line.strip_prefix('*').unwrap_or(line);
        line.trim_start_matches(is_white_space_like)
    }
    fn is_line_break(ch: char) -> bool {
        matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
    }
    fn is_white_space_like(ch: char) -> bool {
        is_line_break(ch)
            || matches!(
                ch,
                ' ' | '\t'
                    | '\u{000B}'
                    | '\u{000C}'
                    | '\u{00A0}'
                    | '\u{0085}'
                    | '\u{1680}'
                    | '\u{2000}'
                    ..='\u{200B}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
            )
    }
    // ECMA line starts: after `\r\n`, `\n`, `\r`, U+2028 and U+2029.
    let mut lines = Vec::new();
    let mut line_start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if is_line_break(ch) {
            let mut end = index + ch.len_utf8();
            if ch == '\r' {
                if let Some(&(next, '\n')) = chars.peek() {
                    chars.next();
                    end = next + 1;
                }
            }
            lines.push(&text[line_start..end]);
            line_start = end;
        }
    }
    lines.push(&text[line_start..]);
    if lines.len() == 1 {
        return strip_leading_jsdoc_comment(text).to_owned();
    }
    lines
        .iter()
        .map(|line| strip_leading_jsdoc_comment(line.trim_end_matches(is_line_break)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// tsc-port: getSpanOfTokenAtPosition @6.0.3
/// tsc-hash: 1389c564d97e9dbaa92975ba813b8d14180a73654923d1bc6d0817ac357009b0
/// tsc-span: _tsc.js:13983-13997
pub fn get_span_of_token_at_position(source: &SourceFile, pos: usize) -> (usize, usize) {
    // tsc scans exactly one token at `pos` (createScanner(..., text, undefined,
    // pos); scanner.scan()). Scanning the rest of the file into a token
    // vector made every diagnostic cost O(file size); the byte offsets of the
    // first token are the span.
    let (start, end) =
        tsc_syntax::scan_first_token_span(&source.text()[pos..], source.language_variant);
    (pos + start, pos + end)
}

/// tsc-port: getErrorSpanForNode @6.0.3
/// tsc-hash: 2d2ca68c825de352e44893a3a69b54b87090a276ae158a59d05c5e3ebfec35dd
/// tsc-span: _tsc.js:14023-14115
///
/// Byte offsets; callers convert to UTF-16 at diagnostic creation.
pub fn get_error_span_for_node(source: &SourceFile, id: NodeId) -> (usize, usize) {
    let node = source.arena.node(id);
    let mut error_node = Some(id);
    match &node.data() {
        NodeData::SourceFile(_) => {
            let pos = tsc_syntax::skip_trivia(source.text(), 0);
            if pos == source.text().len() {
                return (0, 0);
            }
            return get_span_of_token_at_position(source, pos);
        }
        NodeData::ArrowFunction(data) => {
            return get_error_span_for_arrow_function(source, id, data.body);
        }
        NodeData::CaseClause(data) => {
            let start = tsc_syntax::skip_trivia(source.text(), node.pos as usize);
            return case_clause_span(source, node.end as usize, start, data.statements);
        }
        NodeData::DefaultClause(data) => {
            let start = tsc_syntax::skip_trivia(source.text(), node.pos as usize);
            return case_clause_span(source, node.end as usize, start, data.statements);
        }
        NodeData::ReturnStatement(_) | NodeData::YieldExpression(_) => {
            let pos = tsc_syntax::skip_trivia(source.text(), node.pos as usize);
            return get_span_of_token_at_position(source, pos);
        }
        NodeData::SatisfiesExpression(data) => {
            if let Some(expression) = data.expression {
                let pos = tsc_syntax::skip_trivia(
                    source.text(),
                    source.arena.node(expression).end as usize,
                );
                return get_span_of_token_at_position(source, pos);
            }
        }
        NodeData::JSDocSatisfiesTag(data) => {
            if let Some(tag_name) = data.tag_name {
                let tag_name = source.arena.node(tag_name);
                let pos = tsc_syntax::skip_trivia(source.text(), tag_name.pos as usize);
                return get_span_of_token_at_position(source, pos);
            }
        }
        // tsgo reparses an `@overload` signature into an overload declaration
        // spanning the tag's name (reparser.go:236-240).
        NodeData::JSDocSignature(_)
            if parent_of(source, id)
                .is_some_and(|parent| kind_of(source, parent) == SyntaxKind::JSDocOverloadTag) =>
        {
            if let Some(NodeData::JSDocOverloadTag(tag)) =
                parent_of(source, id).map(|parent| source.arena.node(parent).data())
            {
                error_node = tag.tag_name.or(error_node);
            }
        }
        // tsgo reparses a JSDoc type literal's `@property`/`@param` into a
        // property signature named by the tag's (rightmost) name
        // (reparser.go reparseJSDocTypeLiteral), so its span is that name.
        NodeData::JSDocPropertyTag(_) | NodeData::JSDocParameterTag(_)
            if parent_of(source, id)
                .is_some_and(|parent| kind_of(source, parent) == SyntaxKind::JSDocTypeLiteral) =>
        {
            let name = name_field_of(source, id).map(|name| {
                let binding_node = source.arena.node(name);
                match binding_node.kind {
                    SyntaxKind::QualifiedName => {
                        let data = binding_node
                            .as_qualified_name()
                            .expect("selected payload kind");
                        data.right.unwrap_or(name)
                    }
                    _ => name,
                }
            });
            error_node = name.or(error_node);
        }
        NodeData::Constructor(_) => {
            let start = tsc_syntax::skip_trivia(source.text(), node.pos as usize);
            // Lazily scan up to the `constructor` keyword instead of
            // materializing every token to the end of the file.
            for token in
                tsc_syntax::scan_byte_tokens(&source.text()[start..], source.language_variant)
            {
                if token.kind == SyntaxKind::ConstructorKeyword {
                    return (start, start + token.end as usize);
                }
            }
            return (start, node.end as usize);
        }
        _ => {
            if matches!(
                node.kind,
                SyntaxKind::VariableDeclaration
                    | SyntaxKind::BindingElement
                    | SyntaxKind::ClassDeclaration
                    | SyntaxKind::ClassExpression
                    | SyntaxKind::InterfaceDeclaration
                    | SyntaxKind::ModuleDeclaration
                    | SyntaxKind::EnumDeclaration
                    | SyntaxKind::EnumMember
                    | SyntaxKind::FunctionDeclaration
                    | SyntaxKind::FunctionExpression
                    | SyntaxKind::MethodDeclaration
                    | SyntaxKind::GetAccessor
                    | SyntaxKind::SetAccessor
                    | SyntaxKind::TypeAliasDeclaration
                    | SyntaxKind::PropertyDeclaration
                    | SyntaxKind::PropertySignature
                    | SyntaxKind::NamespaceImport
            ) {
                error_node = name_field_of(source, id);
                // tsgo GetErrorRangeForNode (scanner.go:2603-2607) uses
                // GetNameOfDeclaration: an anonymous function expression is
                // named by what it is assigned to.
                if error_node.is_none() && node.kind == SyntaxKind::FunctionExpression {
                    error_node = get_assigned_name(source, id);
                }
            }
        }
    }

    let Some(error_node) = error_node else {
        return get_span_of_token_at_position(source, node.pos as usize);
    };
    let error = source.arena.node(error_node);
    let is_missing = node_is_missing(source, Some(error_node));
    let pos = if is_missing || node.kind == SyntaxKind::JsxText {
        error.pos as usize
    } else {
        tsc_syntax::skip_trivia(source.text(), error.pos as usize)
    };
    (pos, error.end as usize)
}

fn case_clause_span(
    tree: &impl NodeLookup,
    node_end: usize,
    start: usize,
    statements: Option<NodeArrayId>,
) -> (usize, usize) {
    let end = statements
        .map(|statements| tree.node_array(statements).nodes)
        .and_then(|nodes| nodes.first())
        .map(|&first| tree.node(first).pos as usize)
        .unwrap_or(node_end);
    (start, end)
}

/// tsc-port: getErrorSpanForArrowFunction @6.0.3
/// tsc-hash: 5d0186cc48fbcd0de233dc4fa9c9fafda71af0d8607ddb9c7675cc32f8f4c3ab
/// tsc-span: _tsc.js:14012-14022
///
/// A multi-line arrow body clamps the span to the first line.
fn get_error_span_for_arrow_function(
    source: &SourceFile,
    id: NodeId,
    body: Option<NodeId>,
) -> (usize, usize) {
    let node = source.arena.node(id);
    let pos = tsc_syntax::skip_trivia(source.text(), node.pos as usize);
    if let Some(body) = body {
        if kind_of(source, body) == SyntaxKind::Block {
            let body_node = source.arena.node(body);
            let starts = byte_line_starts(source.text());
            let start_line = line_of_bytes(&starts, body_node.pos as usize);
            let end_line = line_of_bytes(&starts, body_node.end as usize);
            if start_line < end_line {
                return (
                    pos,
                    get_end_line_position(source.text(), &starts, start_line) + 1,
                );
            }
        }
    }
    (pos, node.end as usize)
}

/// tsc isFunctionLikeKind (_tsc.js 12018) + isFunctionLikeDeclarationKind.
pub const fn is_function_like_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::MethodSignature
            | SyntaxKind::CallSignature
            | SyntaxKind::JSDocSignature
            | SyntaxKind::ConstructSignature
            | SyntaxKind::IndexSignature
            | SyntaxKind::FunctionType
            | SyntaxKind::JSDocFunctionType
            | SyntaxKind::ConstructorType
    ) || is_function_like_declaration_kind(kind)
}

/// tsc isFunctionLikeDeclarationKind (_tsc.js 12004).
pub const fn is_function_like_declaration_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::FunctionDeclaration
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::Constructor
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
            | SyntaxKind::FunctionExpression
            | SyntaxKind::ArrowFunction
    )
}

/// tsc-port: isObjectLiteralOrClassExpressionMethodOrAccessor @6.0.3
/// tsc-hash: 7770ac43c5e3642345bac7cdb81f934a594f6bdbf4fa5b3729e44cd09d441f42
/// tsc-span: _tsc.js:14410-14412
pub fn is_object_literal_or_class_expression_method_or_accessor(
    tree: &impl NodeLookup,
    id: NodeId,
) -> bool {
    matches!(
        kind_of(tree, id),
        SyntaxKind::MethodDeclaration | SyntaxKind::GetAccessor | SyntaxKind::SetAccessor
    ) && parent_of(tree, id).is_some_and(|parent| {
        matches!(
            kind_of(tree, parent),
            SyntaxKind::ObjectLiteralExpression | SyntaxKind::ClassExpression
        )
    })
}

/// tsc-port: getImmediatelyInvokedFunctionExpression @6.0.3
/// tsc-hash: 376116f5822935a0b930eb122871cf6a305990b92a0e03ce126f83914ed84686
/// tsc-span: _tsc.js:14595-14607
pub fn get_immediately_invoked_function_expression(
    tree: &impl NodeLookup,
    func: NodeId,
) -> Option<NodeId> {
    if !matches!(
        kind_of(tree, func),
        SyntaxKind::FunctionExpression | SyntaxKind::ArrowFunction
    ) {
        return None;
    }
    let mut prev = func;
    let mut parent = parent_of(tree, func)?;
    while kind_of(tree, parent) == SyntaxKind::ParenthesizedExpression {
        prev = parent;
        parent = parent_of(tree, parent)?;
    }
    match &tree.node(parent).data() {
        NodeData::CallExpression(data) if data.expression == Some(prev) => Some(parent),
        _ => None,
    }
}

/// tsc `node.body` dynamic access for the container kinds bindContainer
/// inspects.
pub fn body_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    tree.node(id).body_field()
}

/// tsgo `ast.IsArrayLiteralOrObjectLiteralDestructuringPattern`: an array
/// or object literal assigned to (or iterated into by `for of`), or nested
/// in one.
pub fn is_array_literal_or_object_literal_destructuring_pattern(
    tree: &impl NodeLookup,
    node: NodeId,
) -> bool {
    if !matches!(
        kind_of(tree, node),
        SyntaxKind::ArrayLiteralExpression | SyntaxKind::ObjectLiteralExpression
    ) {
        return false;
    }
    let Some(parent) = parent_of(tree, node) else {
        return false;
    };
    match &tree.node(parent).data() {
        NodeData::BinaryExpression(binary)
            if binary.left == Some(node)
                && binary
                    .operator_token
                    .is_some_and(|operator| kind_of(tree, operator) == SyntaxKind::EqualsToken) =>
        {
            true
        }
        NodeData::ForOfStatement(statement) if statement.initializer == Some(node) => true,
        NodeData::PropertyAssignment(_) => parent_of(tree, parent).is_some_and(|grandparent| {
            is_array_literal_or_object_literal_destructuring_pattern(tree, grandparent)
        }),
        _ => is_array_literal_or_object_literal_destructuring_pattern(tree, parent),
    }
}

/// tsgo `ast.TryGetTextOfPropertyName`: a property name's text — an
/// identifier's, a string, numeric or bigint literal's, a computed name's
/// literal's, or a JSX namespaced name's `ns:name`.
pub fn try_get_text_of_property_name(tree: &impl NodeLookup, name: NodeId) -> Option<String> {
    match &tree.node(name).data() {
        NodeData::Identifier(_) | NodeData::PrivateIdentifier(_) => {
            id_text(tree, name).map(str::to_owned)
        }
        NodeData::StringLiteral(data) => {
            Some(tree.text_js(data.text).to_string_lossy().into_owned())
        }
        NodeData::NoSubstitutionTemplateLiteral(data) => {
            Some(tree.text_js(data.text).to_string_lossy().into_owned())
        }
        NodeData::NumericLiteral(data) => Some(tree.text_utf8(data.text).to_owned()),
        NodeData::BigIntLiteral(data) => Some(tree.text_utf8(data.text).to_owned()),
        NodeData::ComputedPropertyName(data) => data
            .expression
            .filter(|&expression| is_string_or_numeric_literal_like(tree, expression))
            .and_then(|expression| try_get_text_of_property_name(tree, expression)),
        NodeData::JsxNamespacedName(_) => get_text_of_jsx_namespaced_name(tree, name),
        _ => None,
    }
}

/// tsgo `getContainerNode` (ls): the file, function, accessor, method,
/// class, interface, enum or module a node is in (for a JSDoc type alias,
/// the one its host is in).
pub fn get_container_node(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let mut node = node;
    if is_jsdoc_type_alias(tree, node) {
        // This doesn't just apply to the node immediately under the comment, but to everything in its parent's scope.
        // node.parent = the JSDoc comment, node.parent.parent = the node having the comment.
        // Then we get parent again in the loop.
        node = parent_of(tree, parent_of(tree, node)?)?;
    }
    get_container_node_at_or_above(tree, parent_of(tree, node))
}

/// The first of [`get_container_node`]'s containers at or above `node`.
pub fn get_container_node_at_or_above(
    tree: &impl NodeLookup,
    mut node: Option<NodeId>,
) -> Option<NodeId> {
    loop {
        let current = node?;
        if matches!(
            kind_of(tree, current),
            SyntaxKind::SourceFile
                | SyntaxKind::MethodDeclaration
                | SyntaxKind::MethodSignature
                | SyntaxKind::FunctionDeclaration
                | SyntaxKind::FunctionExpression
                | SyntaxKind::GetAccessor
                | SyntaxKind::SetAccessor
                | SyntaxKind::ClassDeclaration
                | SyntaxKind::InterfaceDeclaration
                | SyntaxKind::EnumDeclaration
                | SyntaxKind::ModuleDeclaration
        ) {
            return Some(current);
        }
        node = parent_of(tree, current);
    }
}

/// tsgo `Node.Initializer()`.
pub fn initializer_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    tree.node(id).initializer_field()
}

/// tsgo `Node.Members()` of a class, interface or type literal.
pub fn members_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeArrayId> {
    let node = tree.node(id);
    match node.kind {
        SyntaxKind::EnumDeclaration | SyntaxKind::MappedType => None,
        _ => node.members_field(),
    }
}

/// tsc `node.asteriskToken` access (bindContainer's IIFE test).
pub fn asterisk_token_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeId> {
    tree.node(id).asterisk_token_field()
}

/// tsc `.statements` of SourceFile/Block/ModuleBlock.
pub fn statements_of(tree: &impl NodeLookup, id: NodeId) -> Option<NodeArrayId> {
    let node = tree.node(id);
    match node.kind {
        SyntaxKind::CaseClause | SyntaxKind::DefaultClause => None,
        _ => node.statements_field(),
    }
}

/// tsc-port: nodeHasName @6.0.3
/// tsc-hash: debb0bab240f8237c96d8122ec3051f641818c1535af8434b059f114f8881fdc
/// tsc-span: _tsc.js:11502-11510
pub fn node_has_name(tree: &impl NodeLookup, statement: NodeId, name: NodeId) -> bool {
    let target = id_text(tree, name);
    if let Some(statement_name) = name_field_of(tree, statement) {
        if kind_of(tree, statement_name) == SyntaxKind::Identifier
            && id_text(tree, statement_name) == target
        {
            return true;
        }
    }
    if let Some(data) = tree.node(statement).as_variable_statement() {
        if let Some(list) = data.declaration_list {
            if let Some(list) = tree.node(list).as_variable_declaration_list() {
                if let Some(declarations) = list.declarations {
                    return tree
                        .node_array(declarations)
                        .nodes
                        .iter()
                        .any(|&declaration| node_has_name(tree, declaration, name));
                }
            }
        }
    }
    false
}

/// tsc-port: isModuleAugmentationExternal @6.0.3
/// tsc-hash: aaba1aaac0a2bbde6e1923580f5a67a0d947ee79784eba560143f321455d79ec
/// tsc-span: _tsc.js:13740-13748
pub fn is_module_augmentation_external(source: &SourceFile, node: NodeId) -> bool {
    let Some(parent) = parent_of(source, node) else {
        return false;
    };
    match kind_of(source, parent) {
        SyntaxKind::SourceFile => source.external_module_indicator.is_some(),
        SyntaxKind::ModuleBlock => {
            let Some(grand) = parent_of(source, parent) else {
                return false;
            };
            is_ambient_module(source, grand)
                && parent_of(source, grand).is_some_and(|great| {
                    kind_of(source, great) == SyntaxKind::SourceFile
                        && source.external_module_indicator.is_none()
                })
        }
        _ => false,
    }
}

/// tsc-port: tryParsePattern @6.0.3
/// tsc-hash: 160377a6950ca7abc1ca3c322c9fc416f93bb49df6d452eba4e70d5703fcd5bc
/// tsc-span: _tsc.js:18773-18781
///
/// None ⇒ more than one `*`; Whole ⇒ no star; Wildcard ⇒ one star.
pub enum ParsedPattern {
    Whole(JsString),
    Wildcard { prefix: JsString, suffix: JsString },
}

pub fn try_parse_pattern<'a>(pattern: impl Into<JsStr<'a>>) -> Option<ParsedPattern> {
    let pattern = pattern.into();
    match pattern.split_once("*") {
        None => Some(ParsedPattern::Whole(pattern.to_owned())),
        Some((prefix, suffix)) => {
            if suffix.split_once("*").is_some() {
                None
            } else {
                Some(ParsedPattern::Wildcard {
                    prefix: prefix.to_owned(),
                    suffix: suffix.to_owned(),
                })
            }
        }
    }
}

/// tsc getRootDeclaration (15990).
pub fn get_root_declaration(tree: &impl NodeLookup, mut node: NodeId) -> NodeId {
    while kind_of(tree, node) == SyntaxKind::BindingElement {
        match parent_of(tree, node).and_then(|pattern| parent_of(tree, pattern)) {
            Some(grand) => node = grand,
            None => break,
        }
    }
    node
}

/// tsc getCombinedNodeFlags via getCombinedFlags (11322).
pub fn get_combined_node_flags(tree: &impl NodeLookup, id: NodeId) -> NodeFlags {
    let mut node = Some(id);
    if kind_of(tree, id) == SyntaxKind::BindingElement {
        node = walk_up_binding_elements_and_patterns(tree, id);
    }
    let Some(mut current) = node else {
        return NodeFlags::NONE;
    };
    let mut flags = node_flags(tree, current);
    if kind_of(tree, current) == SyntaxKind::VariableDeclaration {
        match parent_of(tree, current) {
            Some(parent) => current = parent,
            None => return flags,
        }
    }
    if kind_of(tree, current) == SyntaxKind::VariableDeclarationList {
        flags = NodeFlags::from_bits(flags.bits() | node_flags(tree, current).bits());
        match parent_of(tree, current) {
            Some(parent) => current = parent,
            None => return flags,
        }
    }
    if kind_of(tree, current) == SyntaxKind::VariableStatement {
        flags = NodeFlags::from_bits(flags.bits() | node_flags(tree, current).bits());
    }
    flags
}

/// tsc isBlockOrCatchScoped (13706).
pub fn is_block_or_catch_scoped(tree: &impl NodeLookup, declaration: NodeId) -> bool {
    get_combined_node_flags(tree, declaration).intersects(NodeFlags::BLOCK_SCOPED)
        || is_catch_clause_variable_declaration_or_binding_element(tree, declaration)
}

/// tsc isCatchClauseVariableDeclarationOrBindingElement (13709).
pub fn is_catch_clause_variable_declaration_or_binding_element(
    tree: &impl NodeLookup,
    declaration: NodeId,
) -> bool {
    let root = get_root_declaration(tree, declaration);
    kind_of(tree, root) == SyntaxKind::VariableDeclaration
        && parent_of(tree, root)
            .is_some_and(|parent| kind_of(tree, parent) == SyntaxKind::CatchClause)
}

/// tsc isPartOfParameterDeclaration (15986).
pub fn is_part_of_parameter_declaration(tree: &impl NodeLookup, node: NodeId) -> bool {
    kind_of(tree, get_root_declaration(tree, node)) == SyntaxKind::Parameter
}

/// tsc isParameterPropertyDeclaration (11312).
pub fn is_parameter_property_declaration(
    tree: &impl NodeLookup,
    node: NodeId,
    parent: NodeId,
) -> bool {
    kind_of(tree, node) == SyntaxKind::Parameter
        && has_syntactic_modifier(tree, node, ModifierFlags::PARAMETER_PROPERTY_MODIFIER)
        && kind_of(tree, parent) == SyntaxKind::Constructor
}

/// tsc isAsyncFunction (15834).
pub fn is_async_function(tree: &impl NodeLookup, node: NodeId) -> bool {
    if matches!(
        kind_of(tree, node),
        SyntaxKind::FunctionDeclaration
            | SyntaxKind::FunctionExpression
            | SyntaxKind::ArrowFunction
            | SyntaxKind::MethodDeclaration
    ) {
        return body_of(tree, node).is_some()
            && asterisk_token_of(tree, node).is_none()
            && has_syntactic_modifier(tree, node, ModifierFlags::ASYNC);
    }
    false
}

/// tsc isObjectLiteralMethod (14407).
pub fn is_object_literal_method(tree: &impl NodeLookup, node: NodeId) -> bool {
    kind_of(tree, node) == SyntaxKind::MethodDeclaration
        && parent_of(tree, node)
            .is_some_and(|parent| kind_of(tree, parent) == SyntaxKind::ObjectLiteralExpression)
}

/// tsc isAutoAccessorPropertyDeclaration (12046).
pub fn is_auto_accessor_property_declaration(tree: &impl NodeLookup, node: NodeId) -> bool {
    kind_of(tree, node) == SyntaxKind::PropertyDeclaration
        && has_syntactic_modifier(tree, node, ModifierFlags::ACCESSOR)
}

/// tsc isBindingPattern.
pub fn is_binding_pattern(tree: &impl NodeLookup, node: NodeId) -> bool {
    matches!(
        kind_of(tree, node),
        SyntaxKind::ObjectBindingPattern | SyntaxKind::ArrayBindingPattern
    )
}

/// tsc isAssignmentOperator (17090): FirstAssignment..LastAssignment.
pub fn is_assignment_operator(token: SyntaxKind) -> bool {
    let token = token as u16;
    token >= SyntaxKind::EqualsToken as u16 && token <= SyntaxKind::CaretEqualsToken as u16
}

/// tsc isLeftHandSideExpressionKind (12210); PartiallyEmittedExpression
/// never appears in parse trees, so no unwrapping is needed.
pub fn is_left_hand_side_expression(tree: &impl NodeLookup, node: NodeId) -> bool {
    matches!(
        kind_of(tree, node),
        SyntaxKind::PropertyAccessExpression
            | SyntaxKind::ElementAccessExpression
            | SyntaxKind::NewExpression
            | SyntaxKind::CallExpression
            | SyntaxKind::JsxElement
            | SyntaxKind::JsxSelfClosingElement
            | SyntaxKind::JsxFragment
            | SyntaxKind::TaggedTemplateExpression
            | SyntaxKind::ArrayLiteralExpression
            | SyntaxKind::ParenthesizedExpression
            | SyntaxKind::ObjectLiteralExpression
            | SyntaxKind::ClassExpression
            | SyntaxKind::FunctionExpression
            | SyntaxKind::Identifier
            | SyntaxKind::PrivateIdentifier
            | SyntaxKind::RegularExpressionLiteral
            | SyntaxKind::NumericLiteral
            | SyntaxKind::BigIntLiteral
            | SyntaxKind::StringLiteral
            | SyntaxKind::NoSubstitutionTemplateLiteral
            | SyntaxKind::TemplateExpression
            | SyntaxKind::FalseKeyword
            | SyntaxKind::NullKeyword
            | SyntaxKind::ThisKeyword
            | SyntaxKind::TrueKeyword
            | SyntaxKind::SuperKeyword
            | SyntaxKind::NonNullExpression
            | SyntaxKind::ExpressionWithTypeArguments
            | SyntaxKind::MetaProperty
            | SyntaxKind::ImportKeyword
            | SyntaxKind::MissingDeclaration
    )
}

/// tsc isEntityNameExpression (17128).
pub fn is_entity_name_expression(tree: &impl NodeLookup, node: NodeId) -> bool {
    kind_of(tree, node) == SyntaxKind::Identifier
        || is_property_access_entity_name_expression(tree, node)
}

/// tsc isPropertyAccessEntityNameExpression (17150).
pub fn is_property_access_entity_name_expression(tree: &impl NodeLookup, node: NodeId) -> bool {
    let binding_node = tree.node(node);
    match binding_node.kind {
        SyntaxKind::PropertyAccessExpression => {
            let data = binding_node
                .as_property_access_expression()
                .expect("selected payload kind");

            data.name
                .is_some_and(|name| kind_of(tree, name) == SyntaxKind::Identifier)
                && data
                    .expression
                    .is_some_and(|expression| is_entity_name_expression(tree, expression))
        }
        _ => false,
    }
}

/// tsc isPartOfTypeQuery (14858).
pub fn is_part_of_type_query(tree: &impl NodeLookup, mut node: NodeId) -> bool {
    while matches!(
        kind_of(tree, node),
        SyntaxKind::QualifiedName | SyntaxKind::Identifier
    ) {
        match parent_of(tree, node) {
            Some(parent) => node = parent,
            None => return false,
        }
    }
    kind_of(tree, node) == SyntaxKind::TypeQuery
}

/// tsc isNarrowableReference (part of the 42977 predicate family; the
/// rest lands in stage 3.5). Consulted by bindWorker's access-
/// expression flowNode stamping.
#[inline(always)]
pub fn is_narrowable_reference(source: &SourceFile, expr: NodeId) -> bool {
    let binding_node = source.arena.node(expr);
    match binding_node.kind {
        SyntaxKind::PropertyAccessExpression => {
            let data = binding_node
                .as_property_access_expression()
                .expect("selected payload kind");
            data.expression
                .is_some_and(|expression| is_narrowable_reference(source, expression))
        }
        // tsgo reparses `/** @type {T} */ (x)` into `x as T`, which no arm
        // of its isNarrowableReference admits: a JavaScript cast's
        // parentheses are no reference (webpack's `(upper).variableScope`
        // in a constructor was "used before being assigned").
        SyntaxKind::ParenthesizedExpression => {
            let data = binding_node
                .as_parenthesized_expression()
                .expect("selected payload kind");
            data.expression.is_some_and(|expression| {
                crate::hosted::jsdoc_hosted(source)
                    .cast_of(expression)
                    .is_none()
                    && is_narrowable_reference(source, expression)
            })
        }
        SyntaxKind::NonNullExpression => {
            let data = binding_node
                .as_non_null_expression()
                .expect("selected payload kind");
            data.expression
                .is_some_and(|expression| is_narrowable_reference(source, expression))
        }
        SyntaxKind::ElementAccessExpression => {
            let data = binding_node
                .as_element_access_expression()
                .expect("selected payload kind");

            data.argument_expression.is_some_and(|argument| {
                is_string_or_numeric_literal_like(source, argument)
                    || is_entity_name_expression(source, argument)
            }) && data
                .expression
                .is_some_and(|expression| is_narrowable_reference(source, expression))
        }
        SyntaxKind::BinaryExpression => {
            let data = binding_node
                .as_binary_expression()
                .expect("selected payload kind");

            let operator = data
                .operator_token
                .map(|token| kind_of(source, token))
                .unwrap_or(SyntaxKind::Unknown);
            operator == SyntaxKind::CommaToken
                && data
                    .right
                    .is_some_and(|right| is_narrowable_reference(source, right))
                || is_assignment_operator(operator)
                    && data
                        .left
                        .is_some_and(|left| is_left_hand_side_expression(source, left))
        }
        _ => matches!(
            kind_of(source, expr),
            SyntaxKind::Identifier
                | SyntaxKind::ThisKeyword
                | SyntaxKind::SuperKeyword
                | SyntaxKind::MetaProperty
        ),
    }
}

/// tsc getThisContainer (14476-region): nearest `this`-scoping
/// container above the node.
pub fn get_this_container(
    tree: &impl NodeLookup,
    mut node: NodeId,
    include_arrow_functions: bool,
) -> Option<NodeId> {
    loop {
        node = parent_of(tree, node)?;
        match kind_of(tree, node) {
            SyntaxKind::ComputedPropertyName => {
                node = parent_of(tree, node).and_then(|parent| parent_of(tree, parent))?;
            }
            SyntaxKind::Decorator => {
                if let Some(parent) = parent_of(tree, node) {
                    if kind_of(tree, parent) == SyntaxKind::Parameter {
                        if let Some(grand) = parent_of(tree, parent) {
                            if is_class_element_kind(kind_of(tree, grand)) {
                                node = grand;
                            }
                        }
                    } else if is_class_element_kind(kind_of(tree, parent)) {
                        node = parent;
                    }
                }
            }
            SyntaxKind::ArrowFunction if !include_arrow_functions => {}
            SyntaxKind::ArrowFunction
            | SyntaxKind::FunctionDeclaration
            | SyntaxKind::FunctionExpression
            | SyntaxKind::ModuleDeclaration
            | SyntaxKind::ClassStaticBlockDeclaration
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::PropertySignature
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::MethodSignature
            | SyntaxKind::Constructor
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
            | SyntaxKind::CallSignature
            | SyntaxKind::ConstructSignature
            | SyntaxKind::IndexSignature
            | SyntaxKind::EnumDeclaration
            | SyntaxKind::SourceFile => return Some(node),
            _ => {}
        }
    }
}

fn is_class_element_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Constructor
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
            | SyntaxKind::IndexSignature
            | SyntaxKind::ClassStaticBlockDeclaration
            | SyntaxKind::SemicolonClassElement
    )
}

/// tsc isInTopLevelContext (14528).
pub fn is_in_top_level_context(tree: &impl NodeLookup, mut node: NodeId) -> bool {
    if kind_of(tree, node) == SyntaxKind::Identifier {
        if let Some(parent) = parent_of(tree, node) {
            if matches!(
                kind_of(tree, parent),
                SyntaxKind::ClassDeclaration | SyntaxKind::FunctionDeclaration
            ) && name_field_of(tree, parent) == Some(node)
            {
                node = parent;
            }
        }
    }
    match get_this_container(tree, node, true) {
        Some(container) => kind_of(tree, container) == SyntaxKind::SourceFile,
        None => false,
    }
}

/// tsc isIdentifierName (15685): true when the identifier is a NAME
/// position rather than a reference.
pub fn is_identifier_name(tree: &impl NodeLookup, node: NodeId) -> bool {
    let Some(parent) = parent_of(tree, node) else {
        return false;
    };
    match &tree.node(parent).data() {
        NodeData::PropertyDeclaration(data) => data.name == Some(node),
        NodeData::PropertySignature(data) => data.name == Some(node),
        NodeData::MethodDeclaration(data) => data.name == Some(node),
        NodeData::MethodSignature(data) => data.name == Some(node),
        NodeData::GetAccessor(data) => data.name == Some(node),
        NodeData::SetAccessor(data) => data.name == Some(node),
        NodeData::EnumMember(data) => data.name == Some(node),
        NodeData::PropertyAssignment(data) => data.name == Some(node),
        NodeData::PropertyAccessExpression(data) => data.name == Some(node),
        NodeData::QualifiedName(data) => data.right == Some(node),
        NodeData::BindingElement(data) => data.property_name == Some(node),
        NodeData::ImportSpecifier(data) => data.property_name == Some(node),
        NodeData::ExportSpecifier(_)
        | NodeData::JsxAttribute(_)
        | NodeData::JsxSelfClosingElement(_)
        | NodeData::JsxOpeningElement(_)
        | NodeData::JsxClosingElement(_) => true,
        _ => false,
    }
}

/// tsc-port: isExpressionNode @6.0.3
/// tsc-hash: dbdda74b7f80ed1103f600e9472a5e4449f2b936cf0eb3cca4e3cf845bd2e3e3
/// tsc-span: _tsc.js:14739-14803
pub fn is_expression_node(tree: &impl NodeLookup, node: NodeId) -> bool {
    match kind_of(tree, node) {
        SyntaxKind::SuperKeyword
        | SyntaxKind::NullKeyword
        | SyntaxKind::TrueKeyword
        | SyntaxKind::FalseKeyword
        | SyntaxKind::RegularExpressionLiteral
        | SyntaxKind::ArrayLiteralExpression
        | SyntaxKind::ObjectLiteralExpression
        | SyntaxKind::PropertyAccessExpression
        | SyntaxKind::ElementAccessExpression
        | SyntaxKind::CallExpression
        | SyntaxKind::NewExpression
        | SyntaxKind::TaggedTemplateExpression
        | SyntaxKind::AsExpression
        | SyntaxKind::TypeAssertionExpression
        | SyntaxKind::SatisfiesExpression
        | SyntaxKind::NonNullExpression
        | SyntaxKind::ParenthesizedExpression
        | SyntaxKind::FunctionExpression
        | SyntaxKind::ClassExpression
        | SyntaxKind::ArrowFunction
        | SyntaxKind::VoidExpression
        | SyntaxKind::DeleteExpression
        | SyntaxKind::TypeOfExpression
        | SyntaxKind::PrefixUnaryExpression
        | SyntaxKind::PostfixUnaryExpression
        | SyntaxKind::BinaryExpression
        | SyntaxKind::ConditionalExpression
        | SyntaxKind::SpreadElement
        | SyntaxKind::TemplateExpression
        | SyntaxKind::OmittedExpression
        | SyntaxKind::JsxElement
        | SyntaxKind::JsxSelfClosingElement
        | SyntaxKind::JsxFragment
        | SyntaxKind::YieldExpression
        | SyntaxKind::AwaitExpression => true,
        SyntaxKind::MetaProperty => {
            // !isImportCall(parent) || parent.expression !== node —
            // import() call expressions never have MetaProperty as their
            // expression in parse trees; keep true.
            true
        }
        SyntaxKind::ExpressionWithTypeArguments => parent_of(tree, node).is_some_and(|parent| {
            !matches!(
                kind_of(tree, parent),
                SyntaxKind::HeritageClause | SyntaxKind::JSDocAugmentsTag
            )
        }),
        SyntaxKind::QualifiedName => {
            let mut current = node;
            while let Some(parent) = parent_of(tree, current) {
                if kind_of(tree, parent) == SyntaxKind::QualifiedName {
                    current = parent;
                } else {
                    break;
                }
            }
            is_expression_name_parent(tree, current)
        }
        SyntaxKind::PrivateIdentifier => {
            let Some(parent) = parent_of(tree, node) else {
                return false;
            };
            match &tree.node(parent).data() {
                NodeData::BinaryExpression(data) => {
                    data.left == Some(node)
                        && data
                            .operator_token
                            .is_some_and(|token| kind_of(tree, token) == SyntaxKind::InKeyword)
                }
                _ => false,
            }
        }
        SyntaxKind::Identifier => {
            if is_expression_name_parent(tree, node) {
                return true;
            }
            is_in_expression_context(tree, node)
        }
        SyntaxKind::NumericLiteral
        | SyntaxKind::BigIntLiteral
        | SyntaxKind::StringLiteral
        | SyntaxKind::NoSubstitutionTemplateLiteral
        | SyntaxKind::ThisKeyword => is_in_expression_context(tree, node),
        _ => false,
    }
}

fn is_expression_name_parent(tree: &impl NodeLookup, node: NodeId) -> bool {
    parent_of(tree, node).is_some_and(|parent| {
        matches!(
            kind_of(tree, parent),
            SyntaxKind::TypeQuery
                | SyntaxKind::JSDocLink
                | SyntaxKind::JSDocLinkCode
                | SyntaxKind::JSDocLinkPlain
                | SyntaxKind::JSDocNameReference
        )
    }) || is_jsx_tag_name(tree, node)
}

/// tsc isJSXTagName.
fn is_jsx_tag_name(tree: &impl NodeLookup, node: NodeId) -> bool {
    let Some(parent) = parent_of(tree, node) else {
        return false;
    };
    let binding_node = tree.node(parent);
    match binding_node.kind {
        SyntaxKind::JsxOpeningElement => {
            let data = binding_node
                .as_jsx_opening_element()
                .expect("selected payload kind");
            data.tag_name == Some(node)
        }
        SyntaxKind::JsxSelfClosingElement => {
            let data = binding_node
                .as_jsx_self_closing_element()
                .expect("selected payload kind");
            data.tag_name == Some(node)
        }
        SyntaxKind::JsxClosingElement => {
            let data = binding_node
                .as_jsx_closing_element()
                .expect("selected payload kind");
            data.tag_name == Some(node)
        }
        _ => false,
    }
}

/// tsc-port: isPartOfTypeExpressionWithTypeArguments @6.0.3
/// tsc-hash: 0f2387b198c4ceea64de5780c0199fd0d2a34cbe4abfa7d56c44b4a3e891da24
/// tsc-span: _tsc.js:14272-14274
///
fn is_part_of_type_expression_with_type_arguments(tree: &impl NodeLookup, node: NodeId) -> bool {
    let Some(clause) = parent_of(tree, node) else {
        return false;
    };
    if matches!(
        kind_of(tree, clause),
        SyntaxKind::JSDocImplementsTag | SyntaxKind::JSDocAugmentsTag
    ) {
        return true;
    }
    if kind_of(tree, clause) != SyntaxKind::HeritageClause {
        return false;
    }
    !is_expression_with_type_arguments_in_class_extends_clause(tree, node)
}

/// tsc-port: isExpressionWithTypeArgumentsInClassExtendsClause @6.0.3
/// tsc-hash: dd340f3e994ad8dcb7bf28a1f3de22f232fe32c4364e2df5a607fff05a048c84
/// tsc-span: _tsc.js:17125-17127
///
/// tryGetClassExtendingExpressionWithTypeArguments (17093-17095) over
/// the parse-tree half: heritage-clause parent, class-like
/// grandparent, non-implements token, or an effective class-like host
/// for a JSDoc augments tag.
fn is_expression_with_type_arguments_in_class_extends_clause(
    tree: &impl NodeLookup,
    node: NodeId,
) -> bool {
    let Some(clause) = parent_of(tree, node) else {
        return false;
    };
    if kind_of(tree, clause) == SyntaxKind::JSDocAugmentsTag {
        return get_effective_jsdoc_host(tree, clause).is_some_and(|host| {
            matches!(
                kind_of(tree, host),
                SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
            )
        });
    }
    if kind_of(tree, clause) != SyntaxKind::HeritageClause {
        return false;
    }
    let Some(class) = parent_of(tree, clause) else {
        return false;
    };
    if !matches!(
        kind_of(tree, class),
        SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
    ) {
        return false;
    }
    let Some(data) = tree.node(clause).as_heritage_clause() else {
        return false;
    };
    data.token != SyntaxKind::ImplementsKeyword
}

/// tsc isInExpressionContext (14806-region).
pub fn is_in_expression_context(tree: &impl NodeLookup, node: NodeId) -> bool {
    let Some(parent) = parent_of(tree, node) else {
        return false;
    };
    let binding_node = tree.node(parent);
    match binding_node.kind {
        SyntaxKind::VariableDeclaration => {
            let data = binding_node
                .as_variable_declaration()
                .expect("selected payload kind");
            data.initializer == Some(node)
        }
        SyntaxKind::Parameter => {
            let data = binding_node.as_parameter().expect("selected payload kind");
            data.initializer == Some(node)
        }
        SyntaxKind::PropertyDeclaration => {
            let data = binding_node
                .as_property_declaration()
                .expect("selected payload kind");
            data.initializer == Some(node)
        }
        SyntaxKind::PropertySignature => {
            let data = binding_node
                .as_property_signature()
                .expect("selected payload kind");
            data.initializer == Some(node)
        }
        SyntaxKind::EnumMember => {
            let data = binding_node
                .as_enum_member()
                .expect("selected payload kind");
            data.initializer == Some(node)
        }
        SyntaxKind::PropertyAssignment => {
            let data = binding_node
                .as_property_assignment()
                .expect("selected payload kind");
            data.initializer == Some(node)
        }
        SyntaxKind::BindingElement => {
            let data = binding_node
                .as_binding_element()
                .expect("selected payload kind");
            data.initializer == Some(node)
        }
        SyntaxKind::ExpressionStatement => {
            let data = binding_node
                .as_expression_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::IfStatement => {
            let data = binding_node
                .as_if_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::DoStatement => {
            let data = binding_node
                .as_do_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::WhileStatement => {
            let data = binding_node
                .as_while_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::ReturnStatement => {
            let data = binding_node
                .as_return_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::WithStatement => {
            let data = binding_node
                .as_with_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::SwitchStatement => {
            let data = binding_node
                .as_switch_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::CaseClause => {
            let data = binding_node
                .as_case_clause()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::ThrowStatement => {
            let data = binding_node
                .as_throw_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::ForStatement => {
            let data = binding_node
                .as_for_statement()
                .expect("selected payload kind");

            data.initializer == Some(node)
                && kind_of(tree, node) != SyntaxKind::VariableDeclarationList
                || data.condition == Some(node)
                || data.incrementor == Some(node)
        }
        SyntaxKind::ForInStatement => {
            let data = binding_node
                .as_for_in_statement()
                .expect("selected payload kind");

            data.initializer == Some(node)
                && kind_of(tree, node) != SyntaxKind::VariableDeclarationList
                || data.expression == Some(node)
        }
        SyntaxKind::ForOfStatement => {
            let data = binding_node
                .as_for_of_statement()
                .expect("selected payload kind");

            data.initializer == Some(node)
                && kind_of(tree, node) != SyntaxKind::VariableDeclarationList
                || data.expression == Some(node)
        }
        SyntaxKind::TypeAssertionExpression => {
            let data = binding_node
                .as_type_assertion_expression()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::AsExpression => {
            let data = binding_node
                .as_as_expression()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::TemplateSpan => {
            let data = binding_node
                .as_template_span()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::ComputedPropertyName => {
            let data = binding_node
                .as_computed_property_name()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::Decorator
        | SyntaxKind::JsxExpression
        | SyntaxKind::JsxSpreadAttribute
        | SyntaxKind::SpreadAssignment => true,
        SyntaxKind::ExpressionWithTypeArguments => {
            let data = binding_node
                .as_expression_with_type_arguments()
                .expect("selected payload kind");

            // !isPartOfTypeNode(parent) — for this kind that is
            // isPartOfTypeExpressionWithTypeArguments (14272-14274): a
            // heritage-clause member is a TYPE unless it is the extends
            // expression of a CLASS
            // (isExpressionWithTypeArgumentsInClassExtendsClause,
            // 17093-17127) — class `extends x` is an expression whose
            // identifiers flow-stamp and narrow like any reference;
            // implements clauses and interface extends stay type
            // context. The prior blanket grand != HeritageClause test
            // killed flow nodes (and 2454) under every class extends.
            data.expression == Some(node)
                && !is_part_of_type_expression_with_type_arguments(tree, parent)
        }
        SyntaxKind::ShorthandPropertyAssignment => {
            let data = binding_node
                .as_shorthand_property_assignment()
                .expect("selected payload kind");

            data.object_assignment_initializer == Some(node)
        }
        SyntaxKind::SatisfiesExpression => {
            let data = binding_node
                .as_satisfies_expression()
                .expect("selected payload kind");
            data.expression == Some(node)
            // tsgo (#64482): the name of a function or class expression is a
            // declaration name, not an expression.
        }
        SyntaxKind::FunctionExpression => {
            let data = binding_node
                .as_function_expression()
                .expect("selected payload kind");
            data.name != Some(node)
        }
        SyntaxKind::ClassExpression => {
            let data = binding_node
                .as_class_expression()
                .expect("selected payload kind");
            data.name != Some(node)
        }
        _ => is_expression_node(tree, parent),
    }
}

// ---- the narrowing predicate family (_tsc.js 42977-43076) — these
// GATE flow-node creation: a non-narrowing condition just returns its
// antecedent. ----

/// tsc-port: isNarrowingExpression @6.0.3
/// tsc-hash: dc515ab05fc84edb32f842d53b4a216db3d3dbbe042fb02eb8174aa4d6950d82
/// tsc-span: _tsc.js:42977-43002
pub fn is_narrowing_expression(source: &SourceFile, expr: NodeId) -> bool {
    if kind_of(source, expr) == SyntaxKind::ThisKeyword {
        return true;
    }
    let binding_node = source.arena.node(expr);
    match binding_node.kind {
        SyntaxKind::Identifier => true,
        SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
            contains_narrowable_reference(source, expr)
        }
        SyntaxKind::CallExpression => has_narrowable_argument(source, expr),
        SyntaxKind::ParenthesizedExpression => {
            let data = binding_node
                .as_parenthesized_expression()
                .expect("selected payload kind");

            !is_jsdoc_type_assertion(source, expr)
                && data
                    .expression
                    .is_some_and(|expression| is_narrowing_expression(source, expression))
        }
        SyntaxKind::NonNullExpression => {
            let data = binding_node
                .as_non_null_expression()
                .expect("selected payload kind");
            data.expression
                .is_some_and(|expression| is_narrowing_expression(source, expression))
        }
        SyntaxKind::BinaryExpression => is_narrowing_binary_expression(source, expr),
        SyntaxKind::PrefixUnaryExpression => {
            let data = binding_node
                .as_prefix_unary_expression()
                .expect("selected payload kind");

            data.operator == SyntaxKind::ExclamationToken
                && data
                    .operand
                    .is_some_and(|operand| is_narrowing_expression(source, operand))
        }
        SyntaxKind::TypeOfExpression => {
            let data = binding_node
                .as_type_of_expression()
                .expect("selected payload kind");
            data.expression
                .is_some_and(|expression| is_narrowing_expression(source, expression))
        }
        _ => kind_of(source, expr) == SyntaxKind::ThisKeyword,
    }
}

/// tsc containsNarrowableReference (43021).
pub fn contains_narrowable_reference(source: &SourceFile, expr: NodeId) -> bool {
    if is_narrowable_reference(source, expr) {
        return true;
    }
    if is_optional_chain(source, expr) {
        if let Some(expression) = expression_of(source, expr) {
            return contains_narrowable_reference(source, expression);
        }
    }
    false
}

/// tsc hasNarrowableArgument (43024).
fn has_narrowable_argument(source: &SourceFile, expr: NodeId) -> bool {
    let Some(data) = source.arena.node(expr).as_call_expression() else {
        return false;
    };
    if let Some(arguments) = data.arguments {
        for &argument in source.arena.node_array(arguments).nodes {
            if contains_narrowable_reference(source, argument) {
                return true;
            }
        }
    }
    if let Some(expression) = data.expression {
        if kind_of(source, expression) == SyntaxKind::PropertyAccessExpression {
            if let Some(target) = expression_of(source, expression) {
                if contains_narrowable_reference(source, target) {
                    return true;
                }
            }
        }
    }
    false
}

/// tsc isNarrowingTypeofOperands (43037): `typeof x` against a
/// string-literal-like operand (StringLiteral or
/// NoSubstitutionTemplateLiteral).
fn is_narrowing_typeof_operands(source: &SourceFile, expr1: NodeId, expr2: NodeId) -> bool {
    matches!(
        &source.arena.node(expr1).data(),
        NodeData::TypeOfExpression(data)
            if data.expression.is_some_and(|e| is_narrowable_operand(source, e))
    ) && matches!(
        kind_of(source, expr2),
        SyntaxKind::StringLiteral | SyntaxKind::NoSubstitutionTemplateLiteral
    )
}

/// tsc isNarrowingBinaryExpression (43040).
fn is_narrowing_binary_expression(source: &SourceFile, expr: NodeId) -> bool {
    let Some(data) = source.arena.node(expr).as_binary_expression() else {
        return false;
    };
    let operator = data
        .operator_token
        .map(|token| kind_of(source, token))
        .unwrap_or(SyntaxKind::Unknown);
    let (Some(left), Some(right)) = (data.left, data.right) else {
        return false;
    };
    match operator {
        SyntaxKind::EqualsToken
        | SyntaxKind::BarBarEqualsToken
        | SyntaxKind::AmpersandAmpersandEqualsToken
        | SyntaxKind::QuestionQuestionEqualsToken => contains_narrowable_reference(source, left),
        SyntaxKind::EqualsEqualsToken
        | SyntaxKind::ExclamationEqualsToken
        | SyntaxKind::EqualsEqualsEqualsToken
        | SyntaxKind::ExclamationEqualsEqualsToken => {
            let left = skip_parentheses_pub(source, left);
            let right = skip_parentheses_pub(source, right);
            is_narrowable_operand(source, left)
                || is_narrowable_operand(source, right)
                || is_narrowing_typeof_operands(source, right, left)
                || is_narrowing_typeof_operands(source, left, right)
                || (is_boolean_literal(source, right) && is_narrowing_expression(source, left)
                    || is_boolean_literal(source, left) && is_narrowing_expression(source, right))
        }
        SyntaxKind::InstanceOfKeyword => is_narrowable_operand(source, left),
        SyntaxKind::InKeyword | SyntaxKind::CommaToken => is_narrowing_expression(source, right),
        _ => false,
    }
}

/// tsc isNarrowableOperand (43066).
pub fn is_narrowable_operand(source: &SourceFile, expr: NodeId) -> bool {
    let binding_node = source.arena.node(expr);
    match binding_node.kind {
        SyntaxKind::ParenthesizedExpression => {
            let data = binding_node
                .as_parenthesized_expression()
                .expect("selected payload kind");
            data.expression
                .is_some_and(|expression| is_narrowable_operand(source, expression))
        }
        SyntaxKind::BinaryExpression => {
            let data = binding_node
                .as_binary_expression()
                .expect("selected payload kind");

            let operator = data
                .operator_token
                .map(|token| kind_of(source, token))
                .unwrap_or(SyntaxKind::Unknown);
            match operator {
                SyntaxKind::EqualsToken => data
                    .left
                    .is_some_and(|left| is_narrowable_operand(source, left)),
                SyntaxKind::CommaToken => data
                    .right
                    .is_some_and(|right| is_narrowable_operand(source, right)),
                _ => contains_narrowable_reference(source, expr),
            }
        }
        _ => contains_narrowable_reference(source, expr),
    }
}

/// tsc isBooleanLiteral (12001).
pub fn is_boolean_literal(tree: &impl NodeLookup, node: NodeId) -> bool {
    matches!(
        kind_of(tree, node),
        SyntaxKind::TrueKeyword | SyntaxKind::FalseKeyword
    )
}

/// The `.expression` of expression-carrying kinds used in the flow walk.
pub fn expression_of(tree: &impl NodeLookup, node: NodeId) -> Option<NodeId> {
    let node = tree.node(node);
    match node.kind {
        SyntaxKind::PropertyAccessExpression
        | SyntaxKind::ElementAccessExpression
        | SyntaxKind::CallExpression
        | SyntaxKind::NonNullExpression
        | SyntaxKind::ParenthesizedExpression
        | SyntaxKind::ExpressionStatement
        | SyntaxKind::TypeOfExpression
        | SyntaxKind::DeleteExpression
        | SyntaxKind::SpreadElement
        | SyntaxKind::SpreadAssignment => node.expression_field(),
        _ => None,
    }
}

pub fn skip_parentheses_pub(tree: &impl NodeLookup, mut id: NodeId) -> NodeId {
    while let Some(data) = tree.node(id).as_parenthesized_expression() {
        match data.expression {
            Some(expression) => id = expression,
            None => break,
        }
    }
    id
}

/// tsc `skipParentheses(node, excludeJSDocTypeAssertions)` (15661-15664):
/// with the exclusion, a parenthesized expression that carries a JSDoc
/// `@type` cast in a JavaScript file is an outer expression that is NOT
/// skipped (`OuterExpressionKinds.ExcludeJSDocTypeAssertion`).
pub fn skip_parentheses_excluding_jsdoc_type_assertions(
    source: &SourceFile,
    mut id: NodeId,
    exclude_jsdoc_type_assertions: bool,
) -> NodeId {
    while let Some(data) = source.arena.node(id).as_parenthesized_expression() {
        if exclude_jsdoc_type_assertions && is_jsdoc_type_assertion(source, id) {
            break;
        }
        match data.expression {
            Some(expression) => id = expression,
            None => break,
        }
    }
    id
}

// ---- optional-chain predicates (_tsc.js 11832-11847) ----

/// tsc isOptionalChain (11832).
pub fn is_optional_chain(tree: &impl NodeLookup, node: NodeId) -> bool {
    node_flags(tree, node).intersects(NodeFlags::OPTIONAL_CHAIN)
        && matches!(
            kind_of(tree, node),
            SyntaxKind::PropertyAccessExpression
                | SyntaxKind::ElementAccessExpression
                | SyntaxKind::CallExpression
                | SyntaxKind::NonNullExpression
        )
}

/// tsc isOptionalChainRoot (11836): an optional chain (excluding
/// non-null) with its own `?.` token.
pub fn is_optional_chain_root(tree: &impl NodeLookup, node: NodeId) -> bool {
    if !is_optional_chain(tree, node) || kind_of(tree, node) == SyntaxKind::NonNullExpression {
        return false;
    }
    let binding_node = tree.node(node);
    match binding_node.kind {
        SyntaxKind::PropertyAccessExpression => {
            let data = binding_node
                .as_property_access_expression()
                .expect("selected payload kind");
            data.question_dot_token.is_some()
        }
        SyntaxKind::ElementAccessExpression => {
            let data = binding_node
                .as_element_access_expression()
                .expect("selected payload kind");
            data.question_dot_token.is_some()
        }
        SyntaxKind::CallExpression => {
            let data = binding_node
                .as_call_expression()
                .expect("selected payload kind");
            data.question_dot_token.is_some()
        }
        _ => false,
    }
}

/// tsc isExpressionOfOptionalChainRoot (11839).
pub fn is_expression_of_optional_chain_root(tree: &impl NodeLookup, node: NodeId) -> bool {
    parent_of(tree, node).is_some_and(|parent| {
        is_optional_chain_root(tree, parent) && expression_of(tree, parent) == Some(node)
    })
}

/// tsc isOutermostOptionalChain (11842).
pub fn is_outermost_optional_chain(tree: &impl NodeLookup, node: NodeId) -> bool {
    let Some(parent) = parent_of(tree, node) else {
        return true;
    };
    !is_optional_chain(tree, parent)
        || is_optional_chain_root(tree, parent)
        || Some(node) != expression_of(tree, parent)
}

/// tsc isNullishCoalesce (11845).
pub fn is_nullish_coalesce(tree: &impl NodeLookup, node: NodeId) -> bool {
    matches!(
        &tree.node(node).data(),
        NodeData::BinaryExpression(data)
            if data.operator_token.is_some_and(|token| {
                kind_of(tree, token) == SyntaxKind::QuestionQuestionToken
            })
    )
}

// ---- assignment-target + logical-operator predicates ----

/// tsc isBinaryLogicalOperator (17077) + isLogicalOrCoalescingBinaryOperator (17084).
pub fn is_logical_or_coalescing_binary_operator(token: SyntaxKind) -> bool {
    matches!(
        token,
        SyntaxKind::BarBarToken
            | SyntaxKind::AmpersandAmpersandToken
            | SyntaxKind::QuestionQuestionToken
    )
}

/// tsc isLogicalOrCoalescingBinaryExpression (17087).
pub fn is_logical_or_coalescing_binary_expression(tree: &impl NodeLookup, expr: NodeId) -> bool {
    matches!(
        &tree.node(expr).data(),
        NodeData::BinaryExpression(data)
            if data.operator_token.is_some_and(|token| {
                is_logical_or_coalescing_binary_operator(kind_of(tree, token))
            })
    )
}

/// tsc isLogicalOrCoalescingAssignmentOperator (17098-region).
pub fn is_logical_or_coalescing_assignment_operator(token: SyntaxKind) -> bool {
    matches!(
        token,
        SyntaxKind::BarBarEqualsToken
            | SyntaxKind::AmpersandAmpersandEqualsToken
            | SyntaxKind::QuestionQuestionEqualsToken
    )
}

/// tsc isLogicalOrCoalescingAssignmentExpression.
pub fn is_logical_or_coalescing_assignment_expression(
    tree: &impl NodeLookup,
    expr: NodeId,
) -> bool {
    matches!(
        &tree.node(expr).data(),
        NodeData::BinaryExpression(data)
            if data.operator_token.is_some_and(|token| {
                is_logical_or_coalescing_assignment_operator(kind_of(tree, token))
            })
    )
}

/// tsc isAssignmentExpression(node, excludeCompoundAssignment=true).
pub fn is_assignment_expression_simple(tree: &impl NodeLookup, node: NodeId) -> bool {
    matches!(
        &tree.node(node).data(),
        NodeData::BinaryExpression(data)
            if data.operator_token.is_some_and(|token| {
                kind_of(tree, token) == SyntaxKind::EqualsToken
            }) && data.left.is_some_and(|left| {
                is_left_hand_side_expression(tree, left)
            })
    )
}

/// tsc isDestructuringAssignment (17114).
pub fn is_destructuring_assignment(tree: &impl NodeLookup, node: NodeId) -> bool {
    if !is_assignment_expression_simple(tree, node) {
        return false;
    }
    let Some(data) = tree.node(node).as_binary_expression() else {
        return false;
    };
    data.left.is_some_and(|left| {
        matches!(
            kind_of(tree, left),
            SyntaxKind::ObjectLiteralExpression | SyntaxKind::ArrayLiteralExpression
        )
    })
}

/// tsc-port: getAssignmentTarget @6.0.3
/// tsc-hash: 75e46b99fd92e3e44e166d65e2e2922f5a567bf35563b3e1884012240bc34a92
/// tsc-span: _tsc.js:15536-15579
pub fn is_assignment_target(tree: &impl NodeLookup, node: NodeId) -> bool {
    let mut node = node;
    let mut parent = match parent_of(tree, node) {
        Some(parent) => parent,
        None => return false,
    };
    loop {
        let binding_node = tree.node(parent);
        match binding_node.kind {
            SyntaxKind::BinaryExpression => {
                let data = binding_node
                    .as_binary_expression()
                    .expect("selected payload kind");

                let operator = data
                    .operator_token
                    .map(|token| kind_of(tree, token))
                    .unwrap_or(SyntaxKind::Unknown);
                return is_assignment_operator(operator) && data.left == Some(node);
            }
            SyntaxKind::PrefixUnaryExpression => {
                let data = binding_node
                    .as_prefix_unary_expression()
                    .expect("selected payload kind");

                return matches!(
                    data.operator,
                    SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
                );
            }
            SyntaxKind::PostfixUnaryExpression => {
                let data = binding_node
                    .as_postfix_unary_expression()
                    .expect("selected payload kind");

                return matches!(
                    data.operator,
                    SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
                );
            }
            SyntaxKind::ForInStatement => {
                let data = binding_node
                    .as_for_in_statement()
                    .expect("selected payload kind");
                return data.initializer == Some(node);
            }
            SyntaxKind::ForOfStatement => {
                let data = binding_node
                    .as_for_of_statement()
                    .expect("selected payload kind");
                return data.initializer == Some(node);
            }
            SyntaxKind::ParenthesizedExpression
            | SyntaxKind::ArrayLiteralExpression
            | SyntaxKind::SpreadElement
            | SyntaxKind::NonNullExpression => {
                node = parent;
            }
            SyntaxKind::SpreadAssignment => {
                node = match parent_of(tree, parent) {
                    Some(grand) => grand,
                    None => return false,
                };
            }
            SyntaxKind::ShorthandPropertyAssignment => {
                let data = binding_node
                    .as_shorthand_property_assignment()
                    .expect("selected payload kind");

                if data.name != Some(node) {
                    return false;
                }
                node = match parent_of(tree, parent) {
                    Some(grand) => grand,
                    None => return false,
                };
            }
            SyntaxKind::PropertyAssignment => {
                let data = binding_node
                    .as_property_assignment()
                    .expect("selected payload kind");

                if data.name == Some(node) {
                    return false;
                }
                node = match parent_of(tree, parent) {
                    Some(grand) => grand,
                    None => return false,
                };
            }
            _ => return false,
        }
        parent = match parent_of(tree, node) {
            Some(parent) => parent,
            None => return false,
        };
    }
}

/// tsc isDottedName (17147).
pub fn is_dotted_name(tree: &impl NodeLookup, node: NodeId) -> bool {
    let binding_node = tree.node(node);
    match binding_node.kind {
        SyntaxKind::PropertyAccessExpression => {
            let data = binding_node
                .as_property_access_expression()
                .expect("selected payload kind");
            data.expression
                .is_some_and(|expression| is_dotted_name(tree, expression))
        }
        SyntaxKind::ParenthesizedExpression => {
            let data = binding_node
                .as_parenthesized_expression()
                .expect("selected payload kind");
            data.expression
                .is_some_and(|expression| is_dotted_name(tree, expression))
        }
        _ => matches!(
            kind_of(tree, node),
            SyntaxKind::Identifier
                | SyntaxKind::ThisKeyword
                | SyntaxKind::SuperKeyword
                | SyntaxKind::MetaProperty
        ),
    }
}

/// tsc isPushOrUnshiftIdentifier (15983).
pub fn is_push_or_unshift_identifier(tree: &impl NodeLookup, node: NodeId) -> bool {
    matches!(
        &tree.node(node).data(),
        NodeData::Identifier(data)
            if data.escaped_text == "push" || data.escaped_text == "unshift"
    )
}

/// tsc canHaveFlowNode (15333).
pub fn can_have_flow_node(tree: &impl NodeLookup, node: NodeId) -> bool {
    let kind = kind_of(tree, node);
    if kind as u16 >= SyntaxKind::FirstStatement as u16
        && kind as u16 <= SyntaxKind::LastStatement as u16
    {
        return true;
    }
    matches!(
        kind,
        SyntaxKind::Identifier
            | SyntaxKind::ThisKeyword
            | SyntaxKind::SuperKeyword
            | SyntaxKind::QualifiedName
            | SyntaxKind::MetaProperty
            | SyntaxKind::ElementAccessExpression
            | SyntaxKind::PropertyAccessExpression
            | SyntaxKind::BindingElement
            | SyntaxKind::FunctionExpression
            | SyntaxKind::ArrowFunction
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
    )
}

/// tsc-port: isPotentiallyExecutableNode @6.0.3
/// tsc-hash: b81957d1ca763bf201e860e37f3a0179784246e97cc03654486f850282e3e745
/// tsc-span: _tsc.js:20196-20209
#[inline(always)]
pub fn is_potentially_executable_node(tree: &impl NodeLookup, node: NodeId) -> bool {
    let kind = kind_of(tree, node);
    if kind as u16 >= SyntaxKind::FirstStatement as u16
        && kind as u16 <= SyntaxKind::LastStatement as u16
    {
        if let Some(data) = tree.node(node).as_variable_statement() {
            let Some(list) = data.declaration_list else {
                return true;
            };
            if get_combined_node_flags(tree, list).intersects(NodeFlags::BLOCK_SCOPED) {
                return true;
            }
            let Some(list_data) = tree.node(list).as_variable_declaration_list() else {
                return true;
            };
            let Some(declarations) = list_data.declarations else {
                return true;
            };
            return tree
                .node_array(declarations)
                .nodes
                .iter()
                .any(|&declaration| {
                    matches!(
                        &tree.node(declaration).data(),
                        NodeData::VariableDeclaration(data) if data.initializer.is_some()
                    )
                });
        }
        return true;
    }
    matches!(
        kind,
        SyntaxKind::ClassDeclaration | SyntaxKind::EnumDeclaration | SyntaxKind::ModuleDeclaration
    )
}

/// Byte-offset line starts (LineMap.line_starts are UTF-16 units; the
/// error-span math below needs bytes).
fn byte_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    let mut chars = text.char_indices().peekable();
    while let Some((byte, ch)) = chars.next() {
        match ch {
            '\r' => {
                let mut next_start = byte + 1;
                if let Some(&(next_byte, '\n')) = chars.peek() {
                    chars.next();
                    next_start = next_byte + 1;
                }
                starts.push(next_start);
            }
            '\n' => starts.push(byte + 1),
            '\u{2028}' | '\u{2029}' => starts.push(byte + ch.len_utf8()),
            _ => {}
        }
    }
    starts
}

fn line_of_bytes(starts: &[usize], pos: usize) -> usize {
    match starts.binary_search(&pos) {
        Ok(line) => line,
        Err(insert) => insert.saturating_sub(1),
    }
}

/// tsc getEndLinePosition (_tsc.js 12890): the last non-line-break
/// position on `line`, in bytes.
fn get_end_line_position(text: &str, starts: &[usize], line: usize) -> usize {
    if line + 1 == starts.len() {
        return text.len().saturating_sub(1);
    }
    let start = starts[line];
    let mut pos = starts[line + 1].saturating_sub(1);
    while pos >= start {
        if text.is_char_boundary(pos) {
            let ch = text[pos..].chars().next();
            match ch {
                Some('\n') | Some('\r') | Some('\u{2028}') | Some('\u{2029}') => {}
                _ => break,
            }
            if pos == 0 {
                break;
            }
            pos -= 1;
        } else {
            pos -= 1;
        }
    }
    pos
}

#[cfg(test)]
#[path = "../tests/unit/node_util/tests.rs"]
mod tests;

/// tsc-port: canHaveDecorators @6.0.3
/// tsc-hash: 55d6b35e1b66572fa2e24ca5a5d956c35dd1bcbef83c1de2d02e4fe8129b7290
/// tsc-span: _tsc.js:28263-28266
pub fn can_have_decorators(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Parameter
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
            | SyntaxKind::ClassExpression
            | SyntaxKind::ClassDeclaration
    )
}
