//! Source-owned import/require rewrite selection shared by module transforms.

use super::*;

/// Whether `root` is a JavaScript source: its `require` calls are rewritten
/// too (tsgo `IsInJSFile`).
pub(super) fn is_javascript_root(
    arena: &TransformArena,
    root: TransformNode,
) -> Result<bool, TransformError> {
    Ok(arena.node(root)?.flags & NodeFlags::JAVA_SCRIPT_FILE.bits() != 0)
}

/// tsgo `visitCallExpression` under rewriteRelativeImportExtensions
/// (transformers/moduletransforms/esmodule.go, commonjsmodule.go): the call
/// the visitor has reached is rewritten when it is an import call with an
/// argument or, in a JavaScript file, a `require` call with one argument
/// (`IsImportCall(node) && len(args) > 0 || IsInJSFile(node) &&
/// IsRequireCall(node, false)`). A string-literal specifier that is not
/// relative stays as it is, so such a call is left untouched.
pub(super) fn rewrites_call(
    arena: &TransformArena,
    node: TransformNode,
    javascript: bool,
) -> Result<bool, TransformError> {
    let Some(call) = arena.node(node)?.as_call_expression() else {
        return Ok(false);
    };
    let source = arena.source(node.source())?.syntax();
    let Some(callee) = call
        .expression
        .and_then(|id| arena.node_ref(node.source(), id))
    else {
        return Ok(false);
    };
    let arguments = node_array_nodes(arena, node.source(), call.arguments)?;
    let Some(first) = arguments.first() else {
        return Ok(false);
    };
    let callee = arena.node(callee)?;
    // isRequireCall is syntactic even when a local declaration shadows
    // require. TypeScript files are excluded.
    let require = javascript
        && arguments.len() == 1
        && matches!(callee.data(), NodeData::Identifier(name) if name.escaped_text == "require");
    // tsgo IsImportCall: `import(...)`, `import.defer(...)` or
    // `import.source(...)`.
    if !require
        && callee.kind != SyntaxKind::ImportKeyword
        && !call.expression.is_some_and(|callee| {
            tsc_syntax::utilities::is_import_phase_meta_property(&source.arena, callee)
        })
    {
        return Ok(false);
    }
    let literal = match arena.node(*first)?.data() {
        NodeData::StringLiteral(data) => Some(arena.text_js(first.source(), data.text)?),
        NodeData::NoSubstitutionTemplateLiteral(data) => {
            Some(arena.text_js(first.source(), data.text)?)
        }
        _ => None,
    };
    Ok(literal.is_none_or(|text| rewrite_relative_module_specifier(text).is_some()))
}

/// tsc-port: rewriteModuleSpecifier @6.0.3
/// tsc-hash: f922e640861acb3c4f3e223a052ecf480ebdc989e9c1d4b545efca742e40aace
/// tsc-span: _tsc.js:93242-93248
pub(super) fn rewrite_literal(
    context: &mut TransformationContext,
    node: TransformNode,
    preserve_jsx: bool,
) -> Result<TransformNode, TransformError> {
    let Some(literal) = context.arena().node(node)?.as_string_literal() else {
        return Ok(node);
    };
    let literal_text = context
        .arena()
        .text_js(node.source(), literal.text)?
        .to_owned();
    let Some(mut text) = rewrite_relative_module_specifier(literal_text.as_js()) else {
        return Ok(node);
    };
    if preserve_jsx && literal_text.as_js().ends_with(".tsx") {
        text.push('x');
    }
    // `setOriginalNode(setTextRange(factory.createStringLiteral(updatedText,
    // node.singleQuote), node), node)`: a fresh literal carrying only the quote
    // preference — no textSourceNode and no hasExtendedUnicodeEscape marker.
    let single_quote = context
        .arena()
        .literal_properties(node)
        .and_then(crate::LiteralNodeProperties::string_literal_single_quote)
        .or_else(|| {
            // A parsed literal keeps the quote it was written with (tsgo
            // copies the token's SingleQuote flag).
            let record = context.arena().node(node).ok()?;
            if record.end == u32::MAX {
                return None;
            }
            let last = (record.end as usize).checked_sub(1)?;
            let byte = context
                .arena()
                .source(node.source())
                .ok()?
                .syntax()
                .text()
                .as_bytes()
                .get(last)
                .copied()?;
            Some(byte == b'\'')
        });
    let text = text.to_utf16();
    context
        .factory()?
        .update_string_literal(node, &text, single_quote, None)
}

/// tsc-port: createRewriteRelativeImportExtensionsHelper @6.0.3
/// tsc-hash: 9f8e5ae8ebf093baa14531dc1f3004059db1d12d91bc0e509c9ef8a880761e0a
/// tsc-span: _tsc.js:26013-26021
pub(super) fn rewrite_argument(
    context: &mut TransformationContext,
    argument: TransformNode,
    preserve_jsx: bool,
) -> Result<TransformNode, TransformError> {
    if matches!(
        context.arena().node(argument)?.kind,
        SyntaxKind::StringLiteral | SyntaxKind::NoSubstitutionTemplateLiteral
    ) {
        return rewrite_literal(context, argument, preserve_jsx);
    }
    create_rewrite_helper_call(context, argument, preserve_jsx)
}

/// Lowered imports call this for any non-StringLiteral argument, including
/// no-substitution templates; native import/require shims exclude both forms.
pub(super) fn create_rewrite_helper_call(
    context: &mut TransformationContext,
    argument: TransformNode,
    preserve_jsx: bool,
) -> Result<TransformNode, TransformError> {
    context.request_emit_helper(crate::EmitHelper::with_text(
        "typescript:rewriteRelativeImportExtensions",
        false,
        REWRITE_RELATIVE_IMPORT_EXTENSIONS_HELPER_TEXT,
        None,
        Vec::new(),
    ))?;
    let source = argument.source();
    let helper = context.factory()?.create_unscoped_helper_identifier(
        source,
        EmitHelperName::RewriteRelativeImportExtension,
    )?;
    let mut arguments = vec![argument];
    if preserve_jsx {
        arguments.push(context.factory()?.create_token(
            source,
            SyntaxKind::TrueKeyword,
            TransformFlags::NONE,
        )?);
    }
    let arguments = context.factory()?.create_node_array(source, arguments)?;
    context.factory()?.create_node(
        source,
        NodeData::CallExpression(tsc_syntax::nodes::CallExpressionData {
            expression: Some(helper.node()),
            question_dot_token: None,
            type_arguments: None,
            arguments: Some(arguments.array()),
        }),
        TransformFlags::NONE,
    )
}
