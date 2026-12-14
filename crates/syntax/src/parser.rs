use crate::ScriptKind;
use crate::{
    MissingNodeRecovery, ParseDiagnosticOrigin, ParseRecovery, ParseRecoveryAction,
    ParseRecoveryEvent, ParseRecoveryKind, ParseTokenSkipSite,
};

mod jsdoc;

use crate::arena::{NodeArena, SubtreeCopier};
use crate::for_each_child::for_each_child;
use crate::incremental::{
    IncrementalParseOptions, IncrementalParseStats, ReusableNode, ReuseLineage, SyntaxCursor,
};
use crate::nodes::{
    ArrayBindingPatternData, ArrayLiteralExpressionData, ArrayTypeData, ArrowFunctionData,
    AsExpressionData, AwaitExpressionData, BigIntLiteralData, BinaryExpressionData,
    BindingElementData, BlockData, BreakStatementData, CallExpressionData, CallSignatureData,
    CaseBlockData, CaseClauseData, CatchClauseData, ClassDeclarationData, ClassExpressionData,
    ClassStaticBlockDeclarationData, ComputedPropertyNameData, ConditionalExpressionData,
    ConditionalTypeData, ConstructSignatureData, ConstructorData, ConstructorTypeData,
    ContinueStatementData, DebuggerStatementData, DecoratorData, DefaultClauseData,
    DeleteExpressionData, DoStatementData, ElementAccessExpressionData, EmptyStatementData,
    EnumDeclarationData, EnumMemberData, ExportAssignmentData, ExportDeclarationData,
    ExportSpecifierData, ExpressionStatementData, ExpressionWithTypeArgumentsData,
    ExternalModuleReferenceData, ForInStatementData, ForOfStatementData, ForStatementData,
    FunctionDeclarationData, FunctionExpressionData, FunctionTypeData, GetAccessorData,
    HeritageClauseData, IdentifierData, IfStatementData, ImportAttributeData, ImportAttributesData,
    ImportClauseData, ImportDeclarationData, ImportEqualsDeclarationData, ImportSpecifierData,
    ImportTypeData, IndexSignatureData, IndexedAccessTypeData, InferTypeData,
    InterfaceDeclarationData, IntersectionTypeData, JSDocNonNullableTypeData,
    JSDocNullableTypeData, JSDocOptionalTypeData, JSDocVariadicTypeData, JsxAttributeData,
    JsxAttributesData, JsxClosingElementData, JsxElementData, JsxExpressionData, JsxFragmentData,
    JsxNamespacedNameData, JsxOpeningElementData, JsxSelfClosingElementData,
    JsxSpreadAttributeData, JsxTextData, LabeledStatementData, LiteralTypeData, MappedTypeData,
    MetaPropertyData, MethodDeclarationData, MethodSignatureData, ModuleBlockData,
    ModuleDeclarationData, NamedExportsData, NamedImportsData, NamedTupleMemberData,
    NamespaceExportData, NamespaceExportDeclarationData, NamespaceImportData, NewExpressionData,
    NoSubstitutionTemplateLiteralData, NodeData, NodeId, NonNullExpressionData, NumericLiteralData,
    ObjectBindingPatternData, ObjectLiteralExpressionData, OmittedExpressionData, OptionalTypeData,
    ParameterData, ParenthesizedExpressionData, ParenthesizedTypeData, PostfixUnaryExpressionData,
    PrefixUnaryExpressionData, PrivateIdentifierData, PropertyAccessExpressionData,
    PropertyAssignmentData, PropertyDeclarationData, PropertySignatureData, QualifiedNameData,
    RegularExpressionLiteralData, RestTypeData, ReturnStatementData, SatisfiesExpressionData,
    SetAccessorData, ShorthandPropertyAssignmentData, SourceFileData, SpreadAssignmentData,
    SpreadElementData, StringLiteralData, SwitchStatementData, TaggedTemplateExpressionData,
    TemplateExpressionData, TemplateHeadData, TemplateLiteralTypeData, TemplateLiteralTypeSpanData,
    TemplateMiddleData, TemplateSpanData, TemplateTailData, ThrowStatementData, TryStatementData,
    TupleTypeData, TypeAliasDeclarationData, TypeAssertionExpressionData, TypeLiteralData,
    TypeOfExpressionData, TypeOperatorData, TypeParameterData, TypePredicateData, TypeQueryData,
    TypeReferenceData, UnionTypeData, VariableDeclarationData, VariableDeclarationListData,
    VariableStatementData, VoidExpressionData, WhileStatementData, WithStatementData,
    YieldExpressionData,
};
use crate::scanner::{is_js_whitespace, is_whitespace_like, LanguageVariant, Scanner};
use crate::{SourceFile, SyntaxKind, TypeReferenceDirective, TypeReferenceDirectiveResolutionMode};
use std::sync::Arc;
use tsc_diagnostics::{
    gen, Diagnostic, DiagnosticArgument, DiagnosticList, DiagnosticMessage, JsString,
    PositionIndex, TextSnapshot,
};
use tsc_diagnostics::{MessageChain, RelatedInfo};
use tsc_types::NodeFlags;

// Expression loops share their continuation tokens. Cover the full
// enum domain so a terminal token needs only a flag lookup before returning.
const EXPRESSION_CONTINUATIONS: [u8; SyntaxKind::Count as usize + 1] = {
    let mut flags = [0; SyntaxKind::Count as usize + 1];
    flags[SyntaxKind::DotToken as usize] = 3;
    flags[SyntaxKind::QuestionDotToken as usize] = 3;
    flags[SyntaxKind::OpenBracketToken as usize] = 3;
    flags[SyntaxKind::NoSubstitutionTemplateLiteral as usize] = 3;
    flags[SyntaxKind::TemplateHead as usize] = 3;
    flags[SyntaxKind::ExclamationToken as usize] = 3;
    flags[SyntaxKind::LessThanToken as usize] = 3;
    flags[SyntaxKind::LessThanLessThanToken as usize] = 3;
    flags[SyntaxKind::OpenParenToken as usize] = 2;
    let mut value = 0;
    while value < flags.len() {
        if let Some(kind) = SyntaxKind::from_u16(value as u16) {
            if get_binary_operator_precedence(kind) >= 0 {
                flags[value] |= 4;
            }
        }
        value += 1;
    }
    flags
};

/// tsc JSDocParsingMode @6.0.3.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum JSDocParsingMode {
    /// Always parse attached JSDoc. This is createSourceFile's default.
    #[default]
    ParseAll = 0,
    /// Never parse attached JSDoc.
    ParseNone = 1,
    /// In TS/TSX parse only comments containing `@see` or `@link`;
    /// JS/JSX still parses every JSDoc comment.
    ParseForTypeErrors = 2,
    /// In TS/TSX parse no JSDoc; JS/JSX still parses every comment.
    ParseForTypeInfo = 3,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParseOptions {
    /// tsgo `ParseSourceFile`'s script kind: the language variant and the
    /// JavaScript context of the parse, kept on the source file.
    pub script_kind: ScriptKind,
    /// tsc createSourceFile defaults to ParseAll. Program/compiler callers
    /// explicitly select ParseForTypeErrors.
    pub js_doc_parsing_mode: JSDocParsingMode,
    /// Program's getSetExternalModuleIndicator callback has already
    /// determined that this non-declaration file is a module (Force or
    /// format/package-driven Auto). The SourceFile root stands in for
    /// tsc's boolean `true` indicator when there is no syntax node.
    pub force_external_module: bool,
    /// Auto module detection under ReactJSX/ReactJSXDev: a real JSX tag
    /// in the parsed tree becomes the external-module indicator.
    pub detect_external_module_from_jsx: bool,
    /// Program-wide id bases (M4 5.0): the multi-file checker parses
    /// file N with bases continuing where file N-1 ended, so NodeId/
    /// NodeArrayId are program-unique (tsc's object-identity property).
    /// Single-file callers keep the 0 defaults.
    pub node_id_base: u32,
    pub node_array_id_base: u32,
}

impl ParseOptions {
    /// tsgo `getLanguageVariant`: JSX for TSX, JSX, JS and JSON.
    pub fn language_variant(&self) -> LanguageVariant {
        match self.script_kind {
            ScriptKind::Tsx | ScriptKind::Jsx | ScriptKind::Js | ScriptKind::Json => {
                LanguageVariant::Jsx
            }
            ScriptKind::Ts | ScriptKind::Unknown => LanguageVariant::Standard,
        }
    }

    /// tsgo's `NodeFlagsJavaScriptFile` context of a JS or JSX parse.
    pub fn javascript_file(&self) -> bool {
        matches!(self.script_kind, ScriptKind::Js | ScriptKind::Jsx)
    }
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            script_kind: ScriptKind::Ts,
            js_doc_parsing_mode: JSDocParsingMode::ParseAll,
            force_external_module: false,
            detect_external_module_from_jsx: false,
            node_id_base: 0,
            node_array_id_base: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum ParsingContext {
    SourceElements = 0,
    BlockStatements = 1,
    SwitchClauses = 2,
    SwitchClauseStatements = 3,
    TypeMembers = 4,
    ClassMembers = 5,
    EnumMembers = 6,
    HeritageClauseElement = 7,
    VariableDeclarations = 8,
    ObjectBindingElements = 9,
    ArrayBindingElements = 10,
    ArgumentExpressions = 11,
    ObjectLiteralMembers = 12,
    JsxAttributes = 13,
    JsxChildren = 14,
    ArrayLiteralMembers = 15,
    Parameters = 16,
    JSDocParameters = 17,
    RestProperties = 18,
    TypeParameters = 19,
    TypeArguments = 20,
    TupleElementTypes = 21,
    HeritageClauses = 22,
    ImportOrExportSpecifiers = 23,
    ImportAttributes = 24,
    JSDocComment = 25,
}

impl ParsingContext {
    const ALL: [Self; 26] = [
        Self::SourceElements,
        Self::BlockStatements,
        Self::SwitchClauses,
        Self::SwitchClauseStatements,
        Self::TypeMembers,
        Self::ClassMembers,
        Self::EnumMembers,
        Self::HeritageClauseElement,
        Self::VariableDeclarations,
        Self::ObjectBindingElements,
        Self::ArrayBindingElements,
        Self::ArgumentExpressions,
        Self::ObjectLiteralMembers,
        Self::JsxAttributes,
        Self::JsxChildren,
        Self::ArrayLiteralMembers,
        Self::Parameters,
        Self::JSDocParameters,
        Self::RestProperties,
        Self::TypeParameters,
        Self::TypeArguments,
        Self::TupleElementTypes,
        Self::HeritageClauses,
        Self::ImportOrExportSpecifiers,
        Self::ImportAttributes,
        Self::JSDocComment,
    ];

    const fn bit(self) -> u32 {
        1_u32 << self as u8
    }
}

trait ParserTruthy {
    fn is_truthy(&self) -> bool;
}

impl ParserTruthy for bool {
    fn is_truthy(&self) -> bool {
        *self
    }
}

impl<T> ParserTruthy for Option<T> {
    fn is_truthy(&self) -> bool {
        self.is_some()
    }
}

impl ParserTruthy for SyntaxKind {
    fn is_truthy(&self) -> bool {
        *self != SyntaxKind::Unknown
    }
}

struct Parser<'text> {
    /// The thread's name cache, held for this parse (identifier names).
    names: tsc_types::names::HeldNameCache,
    scanner: Scanner<'text>,
    source_text: &'text str,
    arena: NodeArena,
    /// Completed siblings of active lists. Each nested list releases its
    /// suffix before its result is pushed by the enclosing list.
    node_stack: Vec<NodeId>,
    /// Root JSDoc tags overlap comment parts, whose array finishes first.
    /// Keep their reusable scratch separate so both arrays copy only once.
    jsdoc_tags: Vec<NodeId>,
    /// The text pieces of the JSDoc comment being parsed, and those of the
    /// tag comment being parsed inside it: empty between comments, kept for
    /// their room.
    jsdoc_comment_pieces: Vec<std::borrow::Cow<'text, str>>,
    jsdoc_tag_comment_pieces: Vec<std::borrow::Cow<'text, str>>,
    /// The open lists' marks, to check that they close in order.
    #[cfg(debug_assertions)]
    node_list_marks: Vec<usize>,
    file_name: JsString,
    language_variant: LanguageVariant,
    javascript_file: bool,
    is_declaration_file: bool,
    positions: Arc<PositionIndex>,
    context_flags: NodeFlags,
    /// tsc parseSourceFileWorker sourceFlags (29208): the initial
    /// context flags (Ambient for declaration files, JavaScriptFile
    /// for JS script kinds) plus parse-time accumulation (Possibly-
    /// ContainsDynamicImport / PossiblyContainsImportMeta) — stamped
    /// on the SourceFile root. tsc never rolls sourceFlags back on
    /// speculation, so lookAhead/tryParse leak them here too.
    source_flags: NodeFlags,
    parse_diagnostics: DiagnosticList,
    parse_recovery: ParseRecovery,
    recovery_statement_start: Option<usize>,
    js_doc_diagnostics: DiagnosticList,
    parse_error_before_next_finished_node: bool,
    parsing_context: u32,
    not_parenthesized_arrow: rustc_hash::FxHashSet<usize>,
    /// tsc's `withJSDoc` is called while parser nodes are completed. Keep
    /// only those possible hosts so attachment materialization does not
    /// require another whole-tree walk after parsing.
    jsdoc_candidates: Vec<NodeId>,
    /// Nodes finished with THIS_NODE_HAS_ERROR, in finish order: the
    /// starting points of the error aggregate in `finalize_tree` (a
    /// rolled-back speculation truncates the list with its candidates).
    error_nodes: Vec<NodeId>,
    /// The child list `NodeArena::attach_children` fills as a node finishes.
    child_scratch: Vec<NodeId>,
    /// Full-start positions whose ordinary scanner token carried
    /// TokenFlags.PrecedingJSDocComment.
    jsdoc_positions: rustc_hash::FxHashSet<usize>,
    /// tsgo statementHasAwaitIdentifier: the top-level statement being
    /// parsed created an `await` identifier outside the constructs that
    /// restore it (functions, classes, imports, property names, ...).
    statement_has_await_identifier: bool,
    /// tsgo possibleAwaitSpans: pairs of top-level statement indices
    /// `[start, end)` that a module reparses in the Await context.
    possible_await_spans: Vec<usize>,
    has_jsdoc_comments: bool,
    syntax_cursor: Option<SyntaxCursor>,
    subtree_copier: Option<SubtreeCopier>,
    incremental_options: IncrementalParseOptions,
    incremental_stats: IncrementalParseStats,
}

/// tsc Tristate: the arrow-function lookahead verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Tristate {
    False,
    True,
    Unknown,
}

struct FinishedParse {
    file_name: JsString,
    language_variant: LanguageVariant,
    is_declaration_file: bool,
    arena: NodeArena,
    root: NodeId,
    parse_diagnostics: DiagnosticList,
    parse_recovery: ParseRecovery,
    js_doc_diagnostics: DiagnosticList,
    referenced_files: Vec<crate::FileReference>,
    type_reference_directives: Vec<TypeReferenceDirective>,
    lib_reference_directives: Vec<crate::FileReference>,
    amd_dependencies: Vec<crate::AmdDependency>,
    module_name: Option<String>,
    has_jsx_import_source_pragma: bool,
    jsx_import_source_pragma: Option<String>,
    has_jsx_runtime_pragma: bool,
    jsx_runtime_pragma: Option<String>,
    comment_directives: Vec<crate::CommentDirective>,
    incremental_stats: IncrementalParseStats,
}

struct ProcessedReferenceDirectives {
    paths: Vec<crate::FileReference>,
    types: Vec<TypeReferenceDirective>,
    libs: Vec<crate::FileReference>,
    amd_dependencies: Vec<crate::AmdDependency>,
    module_name: Option<String>,
    has_jsx_import_source_pragma: bool,
    jsx_import_source_pragma: Option<String>,
    has_jsx_runtime_pragma: bool,
    jsx_runtime_pragma: Option<String>,
}

fn can_have_jsdoc(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::ArrowFunction
            | SyntaxKind::BinaryExpression
            | SyntaxKind::Block
            | SyntaxKind::BreakStatement
            | SyntaxKind::CallSignature
            | SyntaxKind::CaseClause
            | SyntaxKind::ClassDeclaration
            | SyntaxKind::ClassExpression
            | SyntaxKind::ClassStaticBlockDeclaration
            | SyntaxKind::Constructor
            | SyntaxKind::ConstructorType
            | SyntaxKind::ConstructSignature
            | SyntaxKind::ContinueStatement
            | SyntaxKind::DebuggerStatement
            | SyntaxKind::DoStatement
            | SyntaxKind::ElementAccessExpression
            | SyntaxKind::EmptyStatement
            | SyntaxKind::EndOfFileToken
            | SyntaxKind::EnumDeclaration
            | SyntaxKind::EnumMember
            | SyntaxKind::ExportAssignment
            | SyntaxKind::ExportDeclaration
            | SyntaxKind::ExportSpecifier
            | SyntaxKind::ExpressionStatement
            | SyntaxKind::ForInStatement
            | SyntaxKind::ForOfStatement
            | SyntaxKind::ForStatement
            | SyntaxKind::FunctionDeclaration
            | SyntaxKind::FunctionExpression
            | SyntaxKind::FunctionType
            | SyntaxKind::GetAccessor
            | SyntaxKind::Identifier
            | SyntaxKind::IfStatement
            | SyntaxKind::ImportDeclaration
            | SyntaxKind::ImportEqualsDeclaration
            | SyntaxKind::IndexSignature
            | SyntaxKind::InterfaceDeclaration
            | SyntaxKind::JSDocFunctionType
            | SyntaxKind::JSDocSignature
            | SyntaxKind::LabeledStatement
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::MethodSignature
            | SyntaxKind::ModuleDeclaration
            | SyntaxKind::NamedTupleMember
            | SyntaxKind::NamespaceExportDeclaration
            | SyntaxKind::ObjectLiteralExpression
            | SyntaxKind::Parameter
            | SyntaxKind::ParenthesizedExpression
            | SyntaxKind::PropertyAccessExpression
            | SyntaxKind::PropertyAssignment
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::PropertySignature
            | SyntaxKind::ReturnStatement
            | SyntaxKind::SemicolonClassElement
            | SyntaxKind::SetAccessor
            | SyntaxKind::ShorthandPropertyAssignment
            | SyntaxKind::SpreadAssignment
            | SyntaxKind::SwitchStatement
            | SyntaxKind::ThrowStatement
            | SyntaxKind::TryStatement
            | SyntaxKind::TypeAliasDeclaration
            | SyntaxKind::TypeParameter
            | SyntaxKind::VariableDeclaration
            | SyntaxKind::VariableStatement
            | SyntaxKind::WhileStatement
            | SyntaxKind::WithStatement
    )
}

/// Kinds passed through Parser.withJSDoc in TypeScript 6.0.3. This is
/// intentionally narrower than the public canHaveJSDoc table: the latter
/// also admits expression/name shapes whose jsDoc property can be populated
/// by later API transforms, but the source parser never attaches to them.
fn parser_calls_with_jsdoc_for_kind(kind: SyntaxKind) -> bool {
    can_have_jsdoc(kind)
        && !matches!(
            kind,
            SyntaxKind::BinaryExpression
                | SyntaxKind::ElementAccessExpression
                | SyntaxKind::Identifier
                | SyntaxKind::JSDocSignature
                | SyntaxKind::ObjectLiteralExpression
                | SyntaxKind::PropertyAccessExpression
        )
}

/// tsc iterateCommentRanges/getLeadingCommentRanges/getTrailingCommentRanges.
/// Ranges include their delimiters and use parser byte-position space.
pub fn comment_ranges(text: &str, pos: usize, trailing: bool) -> Vec<(usize, usize)> {
    // By bytes: every character that decides here is ASCII but the two
    // Unicode line separators and the white space outside ASCII, and only a
    // byte of 0x80 or more is decoded.
    let bytes = text.as_bytes();
    let mut cursor = pos.min(bytes.len());
    let mut collecting = trailing;
    let mut ranges = Vec::new();
    let mut pending = None;
    if cursor == 0 {
        collecting = true;
        cursor = crate::scanner::get_shebang(text).len();
    }
    'scan: while cursor < bytes.len() {
        match bytes[cursor] {
            byte @ (b'\r' | b'\n') => {
                if byte == b'\r' && bytes.get(cursor + 1) == Some(&b'\n') {
                    cursor += 1;
                }
                cursor += 1;
                if trailing {
                    break;
                }
                collecting = true;
            }
            b' ' | b'\t' | 0x0B | 0x0C => cursor += 1,
            b'/' if bytes.get(cursor + 1) == Some(&b'/') => {
                let start = cursor;
                cursor = single_line_comment_end(bytes, cursor + 2);
                if collecting {
                    if let Some(previous) = pending.replace((start, cursor)) {
                        ranges.push(previous);
                    }
                }
            }
            b'/' if bytes.get(cursor + 1) == Some(&b'*') => {
                let start = cursor;
                cursor += 2;
                cursor = match memchr::memmem::find(&bytes[cursor..], b"*/") {
                    Some(close) => cursor + close + 2,
                    None => bytes.len(),
                };
                if collecting {
                    if let Some(previous) = pending.replace((start, cursor)) {
                        ranges.push(previous);
                    }
                }
            }
            byte if byte >= 0x80 => {
                let ch = text[cursor..]
                    .chars()
                    .next()
                    .expect("cursor is on a UTF-8 boundary");
                if !is_whitespace_like(ch) {
                    break 'scan;
                }
                cursor += ch.len_utf8();
            }
            _ => break 'scan,
        }
    }
    ranges.extend(pending);
    ranges
}

/// Where the text of a `//` comment ends, searched from `from`: at the next
/// line break (LF, CR, U+2028 or U+2029) or at the end of the text.
fn single_line_comment_end(bytes: &[u8], mut from: usize) -> usize {
    loop {
        let Some(offset) = memchr::memchr3(b'\n', b'\r', 0xE2, &bytes[from..]) else {
            return bytes.len();
        };
        let at = from + offset;
        // 0xE2 begins many characters; the line separators are E2 80 A8 and
        // E2 80 A9.
        if bytes[at] != 0xE2
            || (bytes.get(at + 1) == Some(&0x80) && matches!(bytes.get(at + 2), Some(0xA8 | 0xA9)))
        {
            return at;
        }
        from = at + 1;
    }
}

/// tsgo `GetJSDocCommentRanges` of a node of `kind` at full start `pos`.
/// tsgo `scanner.go hasJSDocTag(commentText, "deprecated")` over each `@`
/// of a comment: the tag name followed by whitespace, `}`, `*` or the end.
fn comment_has_deprecated_tag(comment: &str) -> bool {
    comment_has_jsdoc_tag(comment, &["deprecated"])
}

/// Look for all requested tags in one pass, including subsequent @s
/// after a tag with the right prefix but the wrong terminator.
fn comment_has_jsdoc_tag(comment: &str, tags: &[&str]) -> bool {
    let bytes = comment.as_bytes();
    memchr::memchr_iter(b'@', bytes).any(|at| {
        let rest = &bytes[at + 1..];
        tags.iter().any(|tag| {
            rest.strip_prefix(tag.as_bytes()).is_some_and(|after| {
                after
                    .first()
                    .is_none_or(|&byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'}' | b'*'))
            })
        })
    })
}

pub fn jsdoc_comment_ranges(text: &str, kind: SyntaxKind, pos: usize) -> Vec<(usize, usize)> {
    let mut ranges = if matches!(
        kind,
        SyntaxKind::Parameter
            | SyntaxKind::TypeParameter
            | SyntaxKind::FunctionExpression
            | SyntaxKind::ArrowFunction
            | SyntaxKind::ParenthesizedExpression
            | SyntaxKind::VariableDeclaration
            | SyntaxKind::ExportSpecifier
    ) {
        let mut both = comment_ranges(text, pos, true);
        both.extend(comment_ranges(text, pos, false));
        both
    } else {
        comment_ranges(text, pos, false)
    };
    // tsgo `GetJSDocCommentRanges`: a comment of at least four characters
    // starting with `/**`, but no `/**/`.
    ranges.retain(|&(start, end)| {
        end - start >= 4
            && text.as_bytes().get(start + 1) == Some(&b'*')
            && text.as_bytes().get(start + 2) == Some(&b'*')
            && text.as_bytes().get(start + 3) != Some(&b'/')
    });
    ranges
}

#[derive(Debug)]
struct PragmaAttribute<'text> {
    value: &'text str,
    start: usize,
    end: usize,
}

fn skip_pragma_whitespace(text: &str, mut offset: usize) -> usize {
    while let Some(ch) = text[offset..].chars().next() {
        if !is_js_whitespace(ch) {
            break;
        }
        offset += ch.len_utf8();
    }
    offset
}

fn skip_leading_comment_whitespace(text: &str, mut offset: usize) -> usize {
    while let Some(ch) = text[offset..].chars().next() {
        if !is_whitespace_like(ch) {
            break;
        }
        offset += ch.len_utf8();
    }
    offset
}

fn named_pragma_attribute<'text>(
    comment: &'text str,
    comment_start: usize,
    name: &str,
) -> Option<PragmaAttribute<'text>> {
    let mut search = 0;
    while search < comment.len() {
        let ch = comment[search..].chars().next()?;
        if !is_js_whitespace(ch) {
            search += ch.len_utf8();
            continue;
        }
        let mut cursor = search + ch.len_utf8();
        if comment
            .get(cursor..cursor + name.len())
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name))
        {
            cursor += name.len();
            cursor = skip_pragma_whitespace(comment, cursor);
            if comment.as_bytes().get(cursor) != Some(&b'=') {
                search += ch.len_utf8();
                continue;
            }
            cursor += 1;
            cursor = skip_pragma_whitespace(comment, cursor);
            let Some(&quote) = comment.as_bytes().get(cursor) else {
                search += ch.len_utf8();
                continue;
            };
            if quote != b'\'' && quote != b'"' {
                search += ch.len_utf8();
                continue;
            }
            let value_start = cursor + 1;
            let Some(relative_end) = comment[value_start..]
                .bytes()
                .position(|byte| byte == quote)
            else {
                search += ch.len_utf8();
                continue;
            };
            let value_end = value_start + relative_end;
            return Some(PragmaAttribute {
                value: &comment[value_start..value_end],
                start: comment_start + value_start,
                end: comment_start + value_end,
            });
        }
        search += ch.len_utf8();
    }
    None
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RawFileReference {
    file_name: String,
    start: usize,
    end: usize,
    preserve: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RawTypeReferenceDirective {
    reference: RawFileReference,
    resolution_mode: Option<TypeReferenceDirectiveResolutionMode>,
}

#[derive(Default)]
struct RawReferenceDirectives {
    paths: Vec<RawFileReference>,
    types: Vec<RawTypeReferenceDirective>,
    libs: Vec<RawFileReference>,
    amd_dependencies: Vec<crate::AmdDependency>,
    module_name: Option<String>,
    errors: Vec<(usize, usize, &'static tsc_diagnostics::DiagnosticMessage)>,
    has_jsx_import_source_pragma: bool,
    jsx_import_source_pragma: Option<String>,
    has_jsx_runtime_pragma: bool,
    jsx_runtime_pragma: Option<String>,
}

/// tsc-port: extractPragmas(multiLinePragmaRegEx) @6.0.3
/// tsc-hash: 1be7ba54b89b11744fd0f3119a6b69f0b1b1030d107d0b495b48311e8e4b335a
/// tsc-span: _tsc.js:36358-36364
///
/// This deliberately models `/@(\S+)(\s+(?:\S.*)?)?$/gm` rather than
/// splitting into logical lines. Its `\s+` may cross line terminators, and a
/// global match for an unknown pragma can therefore consume a later `@`.
fn observe_multiline_jsx_pragmas(comment: &str, directives: &mut RawReferenceDirectives) {
    let mut search = 0;
    while let Some(relative_at) = comment[search..].find('@') {
        let at = search + relative_at;
        let name_start = at + 1;
        let mut cursor = name_start;
        while let Some(ch) = comment[cursor..].chars().next() {
            if is_js_whitespace(ch) {
                break;
            }
            cursor += ch.len_utf8();
        }
        if cursor == name_start {
            search = name_start;
            continue;
        }

        let name_end = cursor;
        let arguments_start = cursor;
        let mut has_argument_group = false;
        if comment[cursor..]
            .chars()
            .next()
            .is_some_and(is_js_whitespace)
        {
            has_argument_group = true;
            cursor = skip_pragma_whitespace(comment, cursor);
            if cursor < comment.len() {
                while let Some(ch) = comment[cursor..].chars().next() {
                    if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                    cursor += ch.len_utf8();
                }
            }
        }

        let arguments_are_valid = !has_argument_group
            || comment[arguments_start..cursor]
                .chars()
                .any(|ch| !is_js_whitespace(ch));
        if arguments_are_valid {
            let name = &comment[name_start..name_end];
            // `getNamedPragmaArguments` in TypeScript takes the first
            // whitespace-delimited argument. A closing `*/` is comment
            // syntax rather than a pragma value, so argument-less pragmas
            // remain represented by the compatibility booleans only.
            let argument = comment[arguments_start..cursor]
                .split_whitespace()
                .next()
                .filter(|value| *value != "*/")
                .map(str::to_owned);
            if name.eq_ignore_ascii_case("jsximportsource") {
                directives.has_jsx_import_source_pragma = true;
                if argument.is_some() {
                    directives.jsx_import_source_pragma = argument;
                }
            } else if name.eq_ignore_ascii_case("jsxruntime") {
                directives.has_jsx_runtime_pragma = true;
                if argument.is_some() {
                    directives.jsx_runtime_pragma = argument;
                }
            }
        }
        search = cursor;
    }
}

/// tsc-port: processCommentPragmas/processPragmasIntoFields(reference) @6.0.3
/// tsc-hash: 1b63813a23c1caa22bb88c100f69ae4253dd3bc888161c212e173d7f341d7201
/// tsc-span: _tsc.js:36215-36354
///
/// Native projection of tsc's complete leading triple-slash `reference`
/// pragma, including `path`/`types`/`lib` precedence and parseResolutionMode.
/// Invalid-mode diagnostics intentionally cover the `types` value; malformed
/// reference pragmas cover the complete comment range.
fn leading_reference_directives(text: &str) -> RawReferenceDirectives {
    enum RawReferenceDirective {
        Ignored,
        Path(RawFileReference),
        Type(RawTypeReferenceDirective),
        Lib(RawFileReference),
        AmdDependency(crate::AmdDependency),
        AmdModule(String),
        Invalid,
    }

    fn directive_from_comment(
        comment: &str,
        comment_start: usize,
    ) -> Option<(RawReferenceDirective, Option<(usize, usize)>)> {
        let after_slashes = comment.strip_prefix("///")?;
        let after_space = after_slashes.trim_start_matches(is_js_whitespace);
        let after_open = after_space.strip_prefix('<')?;
        let name_end = after_open.find(is_js_whitespace)?;
        let pragma_name = &after_open[..name_end];
        if !after_open[name_end..].contains("/>") {
            return None;
        }
        if pragma_name.eq_ignore_ascii_case("amd-dependency") {
            let path = named_pragma_attribute(comment, comment_start, "path")?;
            return Some((
                RawReferenceDirective::AmdDependency(crate::AmdDependency {
                    path: path.value.into(),
                    name: named_pragma_attribute(comment, comment_start, "name")
                        .map(|attribute| attribute.value.to_owned()),
                }),
                None,
            ));
        }
        if pragma_name.eq_ignore_ascii_case("amd-module") {
            let name = named_pragma_attribute(comment, comment_start, "name")?;
            return Some((
                RawReferenceDirective::AmdModule(name.value.to_owned()),
                None,
            ));
        }
        if !pragma_name.eq_ignore_ascii_case("reference") {
            return None;
        }
        if named_pragma_attribute(comment, comment_start, "no-default-lib")
            .is_some_and(|attribute| attribute.value == "true")
        {
            return Some((RawReferenceDirective::Ignored, None));
        }
        let preserve = named_pragma_attribute(comment, comment_start, "preserve")
            .is_some_and(|attribute| attribute.value == "true");
        if let Some(types) = named_pragma_attribute(comment, comment_start, "types") {
            // tsgo's parseResolutionMode (parser.go:6696-6708) reports any
            // other value, the empty one included, at the attribute's value.
            let mode = named_pragma_attribute(comment, comment_start, "resolution-mode");
            let (resolution_mode, error) = match mode {
                None => (None, None),
                Some(mode) => match mode.value {
                    "import" => (Some(TypeReferenceDirectiveResolutionMode::Import), None),
                    "require" => (Some(TypeReferenceDirectiveResolutionMode::Require), None),
                    _ => (
                        None,
                        Some((mode.start, mode.end.saturating_sub(mode.start))),
                    ),
                },
            };
            return Some((
                RawReferenceDirective::Type(RawTypeReferenceDirective {
                    reference: RawFileReference {
                        file_name: types.value.to_owned(),
                        start: types.start,
                        end: types.end,
                        preserve,
                    },
                    resolution_mode,
                }),
                error,
            ));
        }
        if let Some(lib) = named_pragma_attribute(comment, comment_start, "lib") {
            return Some((
                RawReferenceDirective::Lib(RawFileReference {
                    file_name: lib.value.to_owned(),
                    start: lib.start,
                    end: lib.end,
                    preserve,
                }),
                None,
            ));
        }
        if let Some(path) = named_pragma_attribute(comment, comment_start, "path") {
            return Some((
                RawReferenceDirective::Path(RawFileReference {
                    file_name: path.value.to_owned(),
                    start: path.start,
                    end: path.end,
                    preserve,
                }),
                None,
            ));
        }
        Some((RawReferenceDirective::Invalid, None))
    }

    let mut offset = crate::scanner::get_shebang(text).len();
    let mut directives = RawReferenceDirectives::default();
    loop {
        offset = skip_leading_comment_whitespace(text, offset);
        let rest = &text[offset..];
        if rest.starts_with("//") {
            let length = rest
                .find(['\n', '\r', '\u{2028}', '\u{2029}'])
                .unwrap_or(rest.len());
            if let Some((directive, error)) = directive_from_comment(&rest[..length], offset) {
                match directive {
                    RawReferenceDirective::Ignored => {}
                    RawReferenceDirective::Path(reference) => directives.paths.push(reference),
                    RawReferenceDirective::Type(reference) => directives.types.push(reference),
                    RawReferenceDirective::Lib(reference) => directives.libs.push(reference),
                    RawReferenceDirective::AmdDependency(dependency) => {
                        directives.amd_dependencies.push(dependency);
                    }
                    RawReferenceDirective::AmdModule(name) => {
                        if directives
                            .module_name
                            .as_deref()
                            .is_some_and(|name| !name.is_empty())
                        {
                            directives.errors.push((
                                offset,
                                length,
                                &gen::An_AMD_module_cannot_have_multiple_name_assignments,
                            ));
                        }
                        directives.module_name = Some(name);
                    }
                    RawReferenceDirective::Invalid => directives.errors.push((
                        offset,
                        length,
                        &gen::Invalid_reference_directive_syntax,
                    )),
                }
                if let Some(error) = error {
                    directives.errors.push((
                        error.0,
                        error.1,
                        &gen::resolution_mode_should_be_either_require_or_import,
                    ));
                }
            }
            offset += length;
            continue;
        }
        if let Some(after_open) = rest.strip_prefix("/*") {
            let Some(end) = after_open.find("*/") else {
                observe_multiline_jsx_pragmas(rest, &mut directives);
                break;
            };
            let length = 2 + end + 2;
            observe_multiline_jsx_pragmas(&rest[..length], &mut directives);
            offset += length;
            continue;
        }
        break;
    }
    directives
}

impl<'text> Parser<'text> {
    #[cfg(test)]
    fn new(
        file_name: JsString,
        text: &'text str,
        language_variant: LanguageVariant,
        javascript_file: bool,
    ) -> Self {
        Self::new_with_positions(
            file_name,
            text,
            Arc::new(PositionIndex::new_static(text)),
            language_variant,
            javascript_file,
        )
    }

    fn new_with_positions(
        file_name: JsString,
        text: &'text str,
        positions: Arc<PositionIndex>,
        language_variant: LanguageVariant,
        javascript_file: bool,
    ) -> Self {
        // tsc isDeclarationFileName (36180): .d.ts/.d.cts/.d.mts plus
        // any `.d.<ext>.ts` basename (getDeclarationFileExtension's
        // ".d." probe — arbitrary-extension declaration files like
        // component.d.html.ts).
        let is_declaration_file = file_name.ends_with(".d.ts")
            || file_name.ends_with(".d.cts")
            || file_name.ends_with(".d.mts")
            || (file_name.ends_with(".ts") && {
                // getBaseFileName over normalizeSlashes: both
                // separators split the basename (a `.d.` in a
                // DIRECTORY name must not mark the file ambient).
                let base = file_name
                    .as_js()
                    .split_ascii(b'/')
                    .next_back()
                    .unwrap_or(file_name.as_js());
                let base = base.split_ascii(b'\\').next_back().unwrap_or(base);
                base.contains(".d.")
            });
        // tsc initializeState (29164): JS/JSX script kinds parse with
        // the JavaScriptFile context flag on every node;
        // parseSourceFileWorker (29205) adds Ambient for declaration
        // files. The union is sourceFlags (29208).
        let mut source_flags = NodeFlags::NONE;
        if javascript_file {
            source_flags |= NodeFlags::JAVA_SCRIPT_FILE;
        }
        if is_declaration_file {
            source_flags |= NodeFlags::AMBIENT;
        }
        Self {
            scanner: Scanner::new(text, language_variant),
            source_text: text,
            arena: NodeArena::new(),
            names: {
                // The program's node/symbol counts are not available until
                // after parsing. Use source bytes for the first vocabulary hint.
                tsc_types::names::reserve_capacity_hint(text.len() / 128);
                tsc_types::names::HeldNameCache::take()
            },
            node_stack: Vec::new(),
            jsdoc_tags: Vec::new(),
            jsdoc_comment_pieces: Vec::new(),
            jsdoc_tag_comment_pieces: Vec::new(),
            #[cfg(debug_assertions)]
            node_list_marks: Vec::new(),
            file_name,
            language_variant,
            javascript_file,
            is_declaration_file,
            positions,
            context_flags: source_flags,
            source_flags,
            parse_diagnostics: Vec::new(),
            parse_recovery: ParseRecovery::default(),
            recovery_statement_start: None,
            js_doc_diagnostics: Vec::new(),
            parse_error_before_next_finished_node: false,
            parsing_context: 0,
            not_parenthesized_arrow: rustc_hash::FxHashSet::default(),
            jsdoc_candidates: Vec::new(),
            error_nodes: Vec::new(),
            child_scratch: Vec::new(),
            jsdoc_positions: rustc_hash::FxHashSet::default(),
            statement_has_await_identifier: false,
            possible_await_spans: Vec::new(),
            has_jsdoc_comments: memchr::memmem::find(text.as_bytes(), b"/**").is_some(),
            syntax_cursor: None,
            subtree_copier: None,
            incremental_options: IncrementalParseOptions::default(),
            incremental_stats: IncrementalParseStats::default(),
        }
    }

    fn parse_error_at_position(
        &mut self,
        start: usize,
        length: usize,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) {
        let args = args
            .iter()
            .map(|arg| arg.diagnostic_value().to_owned())
            .collect();
        self.push_parse_diagnostic(start, length, message, args, ParseDiagnosticOrigin::Parser);
        self.parse_error_before_next_finished_node = true;
    }

    fn parse_error_at_current_token(
        &mut self,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) {
        self.parse_error_at_position(
            self.scanner.token_start(),
            self.scanner.pos() - self.scanner.token_start(),
            message,
            args,
        );
    }

    /// A TypeScript 7.1 deprecation the parser reports on a complete tree
    /// (the `assert` form of import attributes): a parse diagnostic whose
    /// recovery record is report-only, so emit is not deferred.
    fn parse_deprecation_at_current_token(&mut self, message: &'static DiagnosticMessage) {
        self.push_parse_diagnostic(
            self.scanner.token_start(),
            self.scanner.pos() - self.scanner.token_start(),
            message,
            Vec::new(),
            ParseDiagnosticOrigin::Deprecation,
        );
        self.parse_error_before_next_finished_node = true;
    }

    /// A grammar error tsgo reports at the current token while parsing on
    /// over a complete tree: a report-only parse diagnostic.
    fn parse_grammar_error_at_current_token(
        &mut self,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) {
        let args = args
            .iter()
            .map(|arg| arg.diagnostic_value().to_owned())
            .collect();
        self.push_parse_diagnostic(
            self.scanner.token_start(),
            self.scanner.pos() - self.scanner.token_start(),
            message,
            args,
            ParseDiagnosticOrigin::Grammar,
        );
        self.parse_error_before_next_finished_node = true;
    }

    /// tsgo's reparser errors (parseErrorAtRange from checkNonIdentifierName):
    /// a report-only parse diagnostic on a complete tree.
    fn parse_reparse_error_at(
        &mut self,
        start: usize,
        end: usize,
        message: &'static DiagnosticMessage,
    ) {
        self.push_parse_diagnostic(
            start,
            end.saturating_sub(start),
            message,
            Vec::new(),
            ParseDiagnosticOrigin::Reparse,
        );
        self.parse_error_before_next_finished_node = true;
    }

    /// The result-bearing face of parseErrorAtCurrentToken used by
    /// parseExpectedMatchingBrackets. tsc attaches related information
    /// only when parseErrorAtPosition actually created a new primary
    /// diagnostic; a same-start dedupe returns `undefined`.
    fn parse_error_at_current_token_with_index(
        &mut self,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) -> Option<usize> {
        let args = args
            .iter()
            .map(|arg| arg.diagnostic_value().to_owned())
            .collect();
        let result = self.push_parse_diagnostic_with_index(
            self.scanner.token_start(),
            self.scanner.pos() - self.scanner.token_start(),
            message,
            args,
            ParseDiagnosticOrigin::Parser,
        );
        self.parse_error_before_next_finished_node = true;
        result
    }

    /// tsc parseErrorAt.
    fn parse_error_at(
        &mut self,
        start: usize,
        end: usize,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) {
        self.parse_error_at_position(start, end.saturating_sub(start), message, args);
    }

    /// tsc parseErrorAtRange.
    fn parse_error_at_range(
        &mut self,
        node: NodeId,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) {
        let (pos, end) = {
            let node = self.arena.node(node);
            (node.pos as usize, node.end as usize)
        };
        self.parse_error_at(pos, end, message, args);
    }

    /// tsc getTextOfNodeFromSourceText (includeTrivia=false).
    fn text_of_node(&self, node: NodeId) -> String {
        let node = self.arena.node(node);
        let end = node.end as usize;
        let start = crate::scanner::skip_trivia(self.scanner.text(), node.pos as usize).min(end);
        self.scanner.text()[start..end].to_owned()
    }

    #[inline]
    fn drain_scanner_errors(&mut self) {
        if self.scanner.has_errors() {
            self.report_scanner_errors();
        }
    }

    #[cold]
    #[inline(never)]
    fn report_scanner_errors(&mut self) {
        for error in self.scanner.take_errors() {
            self.push_parse_diagnostic(
                error.start,
                error.length,
                error.message,
                error.args.into_iter().map(Into::into).collect(),
                match error.trivia_kind {
                    Some(kind) => ParseDiagnosticOrigin::ScannerTrivia(kind),
                    None => ParseDiagnosticOrigin::ScannerToken(self.scanner.token()),
                },
            );
            self.parse_error_before_next_finished_node = true;
        }
    }

    fn token(&self) -> SyntaxKind {
        self.scanner.token()
    }

    /// tsc nextToken: a keyword consumed in keyword position may not contain
    /// escapes; identifier consumption (createIdentifier) bypasses the check
    /// via next_token_without_check.
    fn next_token(&mut self) -> SyntaxKind {
        if is_keyword(self.token())
            && (self.scanner.has_unicode_escape() || self.scanner.has_extended_unicode_escape())
        {
            self.report_escaped_keyword();
        }
        self.next_token_without_check()
    }

    #[cold]
    #[inline(never)]
    fn report_escaped_keyword(&mut self) {
        let retained_before = self.parse_diagnostics.len();
        self.parse_error_at(
            self.scanner.token_start(),
            self.scanner.pos(),
            &gen::Keywords_cannot_contain_escape_characters,
            &[],
        );
        // A same-start report may have been deduplicated. Such a
        // suppressed attempt must not justify a different retained error.
        if self.parse_diagnostics.len() > retained_before {
            let start = self.to_utf16(self.scanner.token_start());
            let end = self.to_utf16(self.scanner.pos());
            self.parse_recovery
                .actions
                .push(ParseRecoveryAction::EscapedKeywordConsumed {
                    token: self.token(),
                    start,
                    length: end.saturating_sub(start),
                    statement_start: self.to_utf16(
                        self.recovery_statement_start
                            .unwrap_or(self.scanner.token_start()),
                    ),
                });
        }
    }

    fn next_token_without_check(&mut self) -> SyntaxKind {
        let token = self.scanner.scan();
        if self.scanner.has_preceding_jsdoc_comment() {
            self.jsdoc_positions.insert(self.scanner.full_start_pos());
        }
        self.drain_scanner_errors();
        token
    }

    /// tsc scanJsxText.
    fn scan_jsx_text(&mut self) -> SyntaxKind {
        let token = self.scanner.scan_jsx_token(true);
        self.drain_scanner_errors();
        token
    }

    /// tsc parser-side reScanJsxToken (allowMultilineJsxText=true).
    fn re_scan_jsx_token(&mut self) -> SyntaxKind {
        let token = self.scanner.re_scan_jsx_token(true);
        self.drain_scanner_errors();
        token
    }

    /// tsc scanJsxIdentifier.
    fn scan_jsx_identifier(&mut self) -> SyntaxKind {
        let token = self.scanner.scan_jsx_identifier();
        self.drain_scanner_errors();
        token
    }

    /// tsc scanJsxAttributeValue.
    fn scan_jsx_attribute_value(&mut self) -> SyntaxKind {
        let token = self.scanner.scan_jsx_attribute_value();
        self.drain_scanner_errors();
        token
    }

    fn node_pos(&self) -> usize {
        self.scanner.full_start_pos()
    }

    fn finish_node(&mut self, id: NodeId, pos: usize) -> NodeId {
        self.finish_node_at(id, pos, self.scanner.full_start_pos())
    }

    /// tsc-port: parseExpected @6.0.3
    /// tsc-hash: 6bdef5de4e667c786cab20a05aa70e307d1ec2f77aa38a5c8dff953632c843ca
    /// tsc-span: _tsc.js:29578-29591
    /// d2: d2:628509734c564024831c390c8dbbf7f8d458f30e2b325ef0c724efaa60117cf9
    fn parse_expected(
        &mut self,
        kind: SyntaxKind,
        message: Option<&'static DiagnosticMessage>,
    ) -> bool {
        if self.token() == kind {
            self.next_token();
            return true;
        }

        self.report_expected_token(kind, message)
    }

    /// tsc parseExpected with shouldAdvance=false: the JSX productions check
    /// the token and report, then pick the follow-up scan mode themselves.
    fn parse_expected_without_advancing(
        &mut self,
        kind: SyntaxKind,
        message: Option<&'static DiagnosticMessage>,
    ) -> bool {
        if self.token() == kind {
            return true;
        }

        self.report_expected_token(kind, message)
    }

    #[cold]
    #[inline(never)]
    fn report_expected_token(
        &mut self,
        kind: SyntaxKind,
        message: Option<&'static DiagnosticMessage>,
    ) -> bool {
        if let Some(message) = message {
            self.parse_error_at_current_token(message, &[]);
        } else {
            self.parse_error_at_current_token(&gen::_0_expected, &[&token_to_string(kind)]);
        }
        false
    }

    /// tsc-port: parseExpectedMatchingBrackets @6.0.3
    /// tsc-hash: 4c67e416302b544a64896ae552a999fd4b89649e6f1218ead0f3c13c686026e7
    /// tsc-span: _tsc.js:29687-29702
    fn parse_expected_matching_brackets(
        &mut self,
        open_kind: SyntaxKind,
        close_kind: SyntaxKind,
        open_parsed: bool,
        open_position: usize,
    ) {
        if self.token() == close_kind {
            self.next_token();
            return;
        }
        let close_text = token_to_string(close_kind);
        let last_error =
            self.parse_error_at_current_token_with_index(&gen::_0_expected, &[&close_text]);
        if !open_parsed {
            return;
        }
        if let Some(index) = last_error {
            self.add_matching_bracket_related(index, open_kind, close_kind, open_position);
        }
    }

    /// tsgo `parseExpectedMatchingBrackets` and its two import-attribute
    /// counterparts: the related row is empty at the open token's position
    /// (tsc's covered the token's first character).
    fn add_matching_bracket_related(
        &mut self,
        diagnostic_index: usize,
        open_kind: SyntaxKind,
        close_kind: SyntaxKind,
        open_position: usize,
    ) {
        let start = self.to_utf16(open_position);
        let args = [token_to_string(open_kind), token_to_string(close_kind)];
        self.parse_diagnostics[diagnostic_index]
            .related
            .push(RelatedInfo {
                file_name: Some(self.file_name.clone()),
                start: Some(start),
                length: Some(0),
                message: MessageChain::new(
                    &gen::The_parser_expected_to_find_a_1_to_match_the_0_token_here,
                    &args,
                ),
            });
    }

    /// parseImportType and parseImportAttributes do not call
    /// parseExpectedMatchingBrackets. Their handwritten tsc path
    /// checks `lastOrUndefined(parseDiagnostics)` after a failed close
    /// parse, so a same-start dedupe still gains the related row.
    fn parse_expected_close_brace_with_last_error_related(&mut self, open_position: usize) {
        if self.parse_expected(SyntaxKind::CloseBraceToken, None) {
            return;
        }
        let Some(index) = self.parse_diagnostics.len().checked_sub(1) else {
            return;
        };
        if self.parse_diagnostics[index].code() == gen::_0_expected.code {
            self.add_matching_bracket_related(
                index,
                SyntaxKind::OpenBraceToken,
                SyntaxKind::CloseBraceToken,
                open_position,
            );
        }
    }

    fn parse_optional(&mut self, kind: SyntaxKind) -> bool {
        if self.token() == kind {
            self.next_token();
            true
        } else {
            false
        }
    }

    fn parse_token_node(&mut self) -> NodeId {
        let kind = self.token();
        let pos = self.scanner.full_start_pos();
        let id = self
            .arena
            .alloc_token(kind, pos, self.scanner.pos(), NodeFlags::NONE);
        self.next_token();
        self.finish_node(id, pos)
    }

    /// tsc createMissingNode: reportAtCurrentPosition=true errors at the
    /// token FULL start with length 0; otherwise at the current token span.
    fn create_missing_node(
        &mut self,
        kind: SyntaxKind,
        report_at_current_position: bool,
        message: Option<&'static DiagnosticMessage>,
        args: &[&dyn DiagnosticArgument],
    ) -> NodeId {
        let position = self.to_utf16(self.scanner.full_start_pos());
        if let Some(message) = message {
            let (start, length) = if report_at_current_position {
                (self.scanner.full_start_pos(), 0)
            } else {
                (
                    self.scanner.token_start(),
                    self.scanner.pos() - self.scanner.token_start(),
                )
            };
            let args = args
                .iter()
                .map(|arg| arg.diagnostic_value().to_owned())
                .collect();
            let (_, event_index) = self.push_parse_diagnostic_with_event(
                start,
                length,
                message,
                args,
                ParseDiagnosticOrigin::Parser,
            );
            self.parse_error_before_next_finished_node = true;
            self.parse_recovery.events[event_index].missing_node =
                Some(MissingNodeRecovery { kind, position });
        } else {
            self.parse_recovery.events.push(ParseRecoveryEvent {
                kind: ParseRecoveryKind::SilentMissingNode(kind),
                start: self.to_utf16(self.scanner.full_start_pos()),
                length: 0,
                full_start: position,
                diagnostic_index: None,
                missing_node: None,
                reparse_start: self.to_utf16(
                    self.recovery_statement_start
                        .unwrap_or(self.scanner.full_start_pos()),
                ),
            });
        }

        // tsc createMissingNode: pos = getNodePos() — the token FULL
        // start (before trivia), observable in binder error spans.
        let pos = self.scanner.full_start_pos();
        let id = self.arena.alloc_missing(kind, pos);
        self.finish_node_at(id, pos, pos)
    }

    /// tsc createIdentifier. tsgo's createIdentifierWithDiagnostic has no
    /// rescan of an Unknown token: with only the ESNext tables, no character
    /// a scan rejects is an identifier (parser.go:5931).
    fn create_identifier_node(
        &mut self,
        is_identifier: bool,
        diagnostic_message: Option<&'static DiagnosticMessage>,
        private_identifier_diagnostic_message: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        if is_identifier {
            return self.parse_identifier();
        }
        if self.token() == SyntaxKind::PrivateIdentifier {
            self.parse_error_at_current_token(
                private_identifier_diagnostic_message
                    .unwrap_or(&gen::Private_identifiers_are_not_allowed_outside_class_bodies),
                &[],
            );
            return self.create_identifier_node(true, None, None);
        }
        let report_at_current_position = self.token() == SyntaxKind::EndOfFileToken;
        let is_reserved_word = self.token().value() >= SyntaxKind::FirstReservedWord.value()
            && self.token().value() <= SyntaxKind::LastReservedWord.value();
        let msg_arg = self.current_token_value();
        let default_message = if is_reserved_word {
            &gen::Identifier_expected_0_is_a_reserved_word_that_cannot_be_used_here
        } else {
            &gen::Identifier_expected
        };
        self.create_missing_node(
            SyntaxKind::Identifier,
            report_at_current_position,
            Some(diagnostic_message.unwrap_or(default_message)),
            &[&msg_arg],
        )
    }

    fn do_in_context<R>(
        &mut self,
        set: NodeFlags,
        clear: NodeFlags,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let saved = self.context_flags;
        self.context_flags =
            NodeFlags::from_bits((self.context_flags | set).bits() & !clear.bits());
        let result = f(self);
        self.context_flags = saved;
        result
    }

    fn try_parse<R: ParserTruthy>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let scanner_state = self.scanner.save();
        let diagnostics_len = self.parse_diagnostics.len();
        let recovery_checkpoint = self.parse_recovery.checkpoint();
        let parse_error_before_next_finished_node = self.parse_error_before_next_finished_node;
        let context_flags = self.context_flags;
        let parsing_context = self.parsing_context;
        let jsdoc_candidates_len = self.jsdoc_candidates.len();
        let error_nodes_len = self.error_nodes.len();
        let statement_has_await_identifier = self.statement_has_await_identifier;

        let result = f(self);
        if !result.is_truthy() {
            self.statement_has_await_identifier = statement_has_await_identifier;
            self.scanner.restore(scanner_state);
            self.parse_diagnostics.truncate(diagnostics_len);
            self.parse_recovery.restore(recovery_checkpoint);
            self.parse_error_before_next_finished_node = parse_error_before_next_finished_node;
            self.context_flags = context_flags;
            self.parsing_context = parsing_context;
            self.jsdoc_candidates.truncate(jsdoc_candidates_len);
            self.error_nodes.truncate(error_nodes_len);
        }
        result
    }

    fn look_ahead<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let scanner_state = self.scanner.save();
        let diagnostics_len = self.parse_diagnostics.len();
        let recovery_checkpoint = self.parse_recovery.checkpoint();
        let parse_error_before_next_finished_node = self.parse_error_before_next_finished_node;
        let context_flags = self.context_flags;
        let parsing_context = self.parsing_context;
        let jsdoc_candidates_len = self.jsdoc_candidates.len();
        let error_nodes_len = self.error_nodes.len();
        let statement_has_await_identifier = self.statement_has_await_identifier;
        let result = f(self);
        self.statement_has_await_identifier = statement_has_await_identifier;
        self.scanner.restore(scanner_state);
        self.parse_diagnostics.truncate(diagnostics_len);
        self.parse_recovery.restore(recovery_checkpoint);
        self.parse_error_before_next_finished_node = parse_error_before_next_finished_node;
        self.context_flags = context_flags;
        self.parsing_context = parsing_context;
        self.jsdoc_candidates.truncate(jsdoc_candidates_len);
        self.error_nodes.truncate(error_nodes_len);
        result
    }

    /// Fresh lists have no candidates. Keep their eligibility and element
    /// parsing paths out of the incremental lookup frame.
    #[inline]
    fn current_node(&self, context: ParsingContext, incremental: bool) -> Option<ReusableNode> {
        debug_assert_eq!(incremental, self.syntax_cursor.is_some());
        if incremental {
            self.current_node_from_cursor(context)
        } else {
            None
        }
    }

    #[inline(never)]
    fn current_node_from_cursor(&self, context: ParsingContext) -> Option<ReusableNode> {
        let cursor = self.syntax_cursor.as_ref().expect("incremental list");
        if !Self::is_reusable_parsing_context(context) || self.parse_error_before_next_finished_node
        {
            return None;
        }
        let candidate = cursor.current_node(self.scanner.full_start_pos() as u32)?;
        let source = cursor.source();
        let node = source.arena.node(candidate.old_node);
        let start = source
            .positions()
            .byte_to_utf16(node.pos)
            .expect("syntax node positions are scalar boundaries");
        let end = source
            .positions()
            .byte_to_utf16(node.end)
            .expect("syntax node positions are scalar boundaries");
        let flags = NodeFlags::from_bits(node.flags);
        if node.pos == node.end && node.kind != SyntaxKind::EndOfFileToken
            || candidate.intersects_change
            || flags.intersects(
                NodeFlags::THIS_NODE_HAS_ERROR | NodeFlags::THIS_NODE_OR_ANY_SUB_NODES_HAS_ERROR,
            )
            || flags & NodeFlags::CONTEXT_FLAGS != self.context_flags & NodeFlags::CONTEXT_FLAGS
            || source
                .parse_recovery
                .events()
                .iter()
                .any(|event| (start..=end).contains(&event.start))
            || source
                .parse_recovery
                .actions()
                .iter()
                .any(|action| action.intersects(start, end))
            || !Self::can_reuse_node(source, candidate.old_node, context)
            // A reused node does not pass its `await` identifiers through
            // tsgo's statement flag (parse_toplevel_statement): one whose
            // text holds `await` is parsed again, so an incremental parse
            // reparses the same top-level statements as a full parse.
            || memchr::memmem::find(
                &source.text().as_bytes()[node.pos as usize..node.end as usize],
                b"await",
            )
            .is_some()
        {
            return None;
        }
        Some(candidate)
    }

    fn consume_node(&mut self, candidate: ReusableNode) -> NodeId {
        let source = Arc::clone(
            self.syntax_cursor
                .as_ref()
                .expect("a reusable candidate has a syntax cursor")
                .source(),
        );
        let copier = self
            .subtree_copier
            .get_or_insert_with(|| SubtreeCopier::new(&source.arena));
        let root = copier.copy_subtree_from(
            &mut self.arena,
            &source.arena,
            candidate.old_node,
            candidate.position_delta,
        );
        debug_assert_eq!(self.arena.node(root).pos, candidate.adjusted_pos);
        debug_assert_eq!(self.arena.node(root).end, candidate.adjusted_end);
        self.incremental_stats.reused_roots.push(root);
        let copied = self.incremental_stats.reused_new_nodes.len();
        self.incremental_stats
            .reused_new_nodes
            .extend(copier.node_lineage().iter().map(|(_, new)| *new));
        self.incremental_stats
            .reused_new_arrays
            .extend(copier.new_arrays().iter().copied());
        let old_root = source.arena.node(candidate.old_node);
        self.incremental_stats.reused_old_ranges.push((
            old_root.pos,
            old_root.end,
            candidate.position_delta,
        ));
        self.incremental_stats.reused_range_roots.push(root);
        if self.incremental_options.record_reuse_lineage {
            self.incremental_stats
                .lineage
                .extend(
                    copier
                        .node_lineage()
                        .iter()
                        .map(|(old_node, new_node)| ReuseLineage {
                            old_node: *old_node,
                            new_node: *new_node,
                        }),
                );
        }
        // The copy comes without parents: its nodes get theirs as finished
        // nodes do, and the copied root gets its own when its new owner
        // finishes.
        for index in copied..self.incremental_stats.reused_new_nodes.len() {
            let node = self.incremental_stats.reused_new_nodes[index];
            self.attach_children(node);
            self.arena.attach_js_doc(node);
        }
        self.scanner
            .reset_token_state(self.arena.node(root).end as usize);
        self.next_token();
        root
    }

    const fn is_reusable_parsing_context(context: ParsingContext) -> bool {
        matches!(
            context,
            ParsingContext::ClassMembers
                | ParsingContext::SwitchClauses
                | ParsingContext::SourceElements
                | ParsingContext::BlockStatements
                | ParsingContext::SwitchClauseStatements
                | ParsingContext::EnumMembers
                | ParsingContext::TypeMembers
                | ParsingContext::VariableDeclarations
                | ParsingContext::JSDocParameters
                | ParsingContext::Parameters
        )
    }

    fn can_reuse_node(source: &SourceFile, id: NodeId, context: ParsingContext) -> bool {
        let node = source.arena.node(id);
        match context {
            ParsingContext::ClassMembers => match node.kind {
                SyntaxKind::Constructor
                | SyntaxKind::IndexSignature
                | SyntaxKind::GetAccessor
                | SyntaxKind::SetAccessor
                | SyntaxKind::PropertyDeclaration
                | SyntaxKind::SemicolonClassElement => true,
                SyntaxKind::MethodDeclaration => {
                    node.data().as_method_declaration().is_some_and(|data| {
                        !data.name.is_some_and(|name| {
                            matches!(
                                &source.arena.node(name).data(),
                                NodeData::Identifier(data) if data.escaped_text == "constructor"
                            )
                        })
                    })
                }
                _ => false,
            },
            ParsingContext::SwitchClauses => {
                matches!(
                    node.data(),
                    NodeData::CaseClause(_) | NodeData::DefaultClause(_)
                )
            }
            ParsingContext::SourceElements
            | ParsingContext::BlockStatements
            | ParsingContext::SwitchClauseStatements => matches!(
                node.kind,
                SyntaxKind::FunctionDeclaration
                    | SyntaxKind::VariableStatement
                    | SyntaxKind::Block
                    | SyntaxKind::IfStatement
                    | SyntaxKind::ExpressionStatement
                    | SyntaxKind::ThrowStatement
                    | SyntaxKind::ReturnStatement
                    | SyntaxKind::SwitchStatement
                    | SyntaxKind::BreakStatement
                    | SyntaxKind::ContinueStatement
                    | SyntaxKind::ForInStatement
                    | SyntaxKind::ForOfStatement
                    | SyntaxKind::ForStatement
                    | SyntaxKind::WhileStatement
                    | SyntaxKind::WithStatement
                    | SyntaxKind::EmptyStatement
                    | SyntaxKind::TryStatement
                    | SyntaxKind::LabeledStatement
                    | SyntaxKind::DoStatement
                    | SyntaxKind::DebuggerStatement
                    | SyntaxKind::ImportDeclaration
                    | SyntaxKind::ImportEqualsDeclaration
                    | SyntaxKind::ExportDeclaration
                    | SyntaxKind::ExportAssignment
                    | SyntaxKind::ModuleDeclaration
                    | SyntaxKind::ClassDeclaration
                    | SyntaxKind::InterfaceDeclaration
                    | SyntaxKind::EnumDeclaration
                    | SyntaxKind::TypeAliasDeclaration
            ),
            ParsingContext::EnumMembers => node.kind == SyntaxKind::EnumMember,
            ParsingContext::TypeMembers => matches!(
                node.kind,
                SyntaxKind::ConstructSignature
                    | SyntaxKind::MethodSignature
                    | SyntaxKind::IndexSignature
                    | SyntaxKind::PropertySignature
                    | SyntaxKind::CallSignature
            ),
            ParsingContext::VariableDeclarations => matches!(
                &node.data(),
                NodeData::VariableDeclaration(data) if data.initializer.is_none()
            ),
            ParsingContext::JSDocParameters | ParsingContext::Parameters => matches!(
                &node.data(),
                NodeData::Parameter(data) if data.initializer.is_none()
            ),
            _ => false,
        }
    }

    fn start_node_list(&mut self) -> usize {
        let mark = self.node_stack.len();
        #[cfg(debug_assertions)]
        self.node_list_marks.push(mark);
        mark
    }

    fn truncate_node_list(&mut self, mark: usize) {
        debug_assert!(self.node_stack.len() >= mark);
        #[cfg(debug_assertions)]
        {
            let last = self.node_list_marks.pop();
            debug_assert_eq!(last, Some(mark), "list frames must close in order");
        }
        self.node_stack.truncate(mark);
        debug_assert_eq!(self.node_stack.len(), mark);
    }

    fn finish_node_list(
        &mut self,
        mark: usize,
        pos: usize,
        end: usize,
        has_trailing_comma: bool,
        role: crate::NodeArrayRole,
    ) -> crate::NodeArrayId {
        let array =
            self.arena
                .alloc_array(&self.node_stack[mark..], pos, end, has_trailing_comma, role);
        self.truncate_node_list(mark);
        array
    }

    fn parse_list(
        &mut self,
        context: ParsingContext,
        parse_element: impl FnMut(&mut Self) -> Option<NodeId>,
    ) -> crate::NodeArrayId {
        self.parse_list_with_module_candidates(context, false, parse_element)
    }

    fn parse_list_with_module_candidates(
        &mut self,
        context: ParsingContext,
        collect_modules: bool,
        mut parse_element: impl FnMut(&mut Self) -> Option<NodeId>,
    ) -> crate::NodeArrayId {
        let incremental = self.syntax_cursor.is_some();
        let saved_context = self.parsing_context;
        self.parsing_context |= context.bit();
        let mark = self.start_node_list();
        let list_pos = self.node_pos();
        let mut function_free = matches!(
            context,
            ParsingContext::SourceElements | ParsingContext::BlockStatements
        );
        let mut modules = Vec::new();

        while !self.is_list_terminator(context) {
            if self.is_list_element(context, false, incremental) {
                let start_pos = self.scanner.full_start_pos();
                let element = self
                    .current_node(context, incremental)
                    .map(|node| self.consume_node(node))
                    .or_else(|| parse_element(self));
                if let Some(element) = element {
                    if function_free || collect_modules {
                        let kind = self.arena.node(element).kind;
                        function_free &= kind != SyntaxKind::FunctionDeclaration;
                        if collect_modules && kind == SyntaxKind::ModuleDeclaration {
                            modules.push(element);
                        }
                    }
                    self.node_stack.push(element);
                    if start_pos == self.scanner.full_start_pos() {
                        self.record_token_skip(ParseTokenSkipSite::ListNoProgress);
                        self.next_token();
                    }
                    continue;
                }
            }
            if self.abort_parsing_list_or_move_to_next_token(context) {
                break;
            }
        }

        self.parsing_context = saved_context;
        let array = self.finish_node_list(
            mark,
            list_pos,
            self.node_pos(),
            false,
            crate::NodeArrayRole::Children,
        );
        if function_free || collect_modules {
            self.arena.record_statement_list_facts(
                array,
                function_free,
                collect_modules.then_some(modules),
            );
        }
        array
    }

    fn parse_delimited_list(
        &mut self,
        context: ParsingContext,
        parse_element: impl FnMut(&mut Self) -> Option<NodeId>,
        consider_semicolon_as_delimiter: bool,
    ) -> crate::NodeArrayId {
        self.parse_delimited_list_worker(context, parse_element, consider_semicolon_as_delimiter)
            .expect("non-speculative element parsers always yield an element")
    }

    /// tsc parseDelimitedList: `None` when an element parser aborts,
    /// which only speculative parsers (parseParameterForSpeculation) do.
    fn parse_delimited_list_worker(
        &mut self,
        context: ParsingContext,
        mut parse_element: impl FnMut(&mut Self) -> Option<NodeId>,
        consider_semicolon_as_delimiter: bool,
    ) -> Option<crate::NodeArrayId> {
        let incremental = self.syntax_cursor.is_some();
        let saved_context = self.parsing_context;
        self.parsing_context |= context.bit();
        let mark = self.start_node_list();
        let list_pos = self.node_pos();

        loop {
            if self.is_list_element(context, false, incremental) {
                let start_pos = self.scanner.full_start_pos();
                let element = self
                    .current_node(context, incremental)
                    .map(|node| self.consume_node(node))
                    .or_else(|| parse_element(self));
                let Some(element) = element else {
                    self.parsing_context = saved_context;
                    self.truncate_node_list(mark);
                    return None;
                };
                self.node_stack.push(element);

                if self.parse_optional(SyntaxKind::CommaToken) {
                    continue;
                }

                if self.is_list_terminator(context) {
                    break;
                }

                self.parse_expected(
                    SyntaxKind::CommaToken,
                    self.expected_comma_diagnostic(context),
                );
                if consider_semicolon_as_delimiter
                    && self.token() == SyntaxKind::SemicolonToken
                    && !self.scanner.has_preceding_line_break()
                {
                    self.record_token_skip(ParseTokenSkipSite::DelimitedSemicolon);
                    self.next_token();
                }
                if start_pos == self.scanner.full_start_pos() {
                    self.record_token_skip(ParseTokenSkipSite::DelimitedNoProgress);
                    self.next_token();
                }
                continue;
            }

            if self.is_list_terminator(context) {
                break;
            }
            if self.abort_parsing_list_or_move_to_next_token(context) {
                break;
            }
        }

        self.parsing_context = saved_context;
        // tsgo NodeList.HasTrailingComma (ast.go:139-145): the list ends after
        // its last element, at a trailing comma or at a token that recovery
        // consumed in its place, such as a semicolon between object literal
        // members.
        let end = self.node_pos();
        let has_trailing_comma = self.node_stack[mark..]
            .last()
            .is_some_and(|&last| (self.arena.node(last).end as usize) < end);
        Some(self.finish_node_list(
            mark,
            list_pos,
            end,
            has_trailing_comma,
            crate::NodeArrayRole::Children,
        ))
    }

    fn is_list_terminator(&mut self, context: ParsingContext) -> bool {
        if self.token() == SyntaxKind::EndOfFileToken {
            return true;
        }

        match context {
            ParsingContext::BlockStatements
            | ParsingContext::SwitchClauses
            | ParsingContext::TypeMembers
            | ParsingContext::ClassMembers
            | ParsingContext::EnumMembers
            | ParsingContext::ObjectLiteralMembers
            | ParsingContext::ObjectBindingElements
            | ParsingContext::ImportOrExportSpecifiers
            | ParsingContext::ImportAttributes => self.token() == SyntaxKind::CloseBraceToken,
            ParsingContext::SwitchClauseStatements => matches!(
                self.token(),
                SyntaxKind::CloseBraceToken | SyntaxKind::CaseKeyword | SyntaxKind::DefaultKeyword
            ),
            ParsingContext::HeritageClauseElement => matches!(
                self.token(),
                SyntaxKind::OpenBraceToken
                    | SyntaxKind::ExtendsKeyword
                    | SyntaxKind::ImplementsKeyword
            ),
            ParsingContext::VariableDeclarations => self.is_variable_declarator_list_terminator(),
            ParsingContext::TypeParameters => matches!(
                self.token(),
                SyntaxKind::GreaterThanToken
                    | SyntaxKind::OpenParenToken
                    | SyntaxKind::OpenBraceToken
                    | SyntaxKind::ExtendsKeyword
                    | SyntaxKind::ImplementsKeyword
            ),
            ParsingContext::ArgumentExpressions => {
                matches!(
                    self.token(),
                    SyntaxKind::CloseParenToken | SyntaxKind::SemicolonToken
                )
            }
            ParsingContext::ArrayLiteralMembers
            | ParsingContext::TupleElementTypes
            | ParsingContext::ArrayBindingElements => self.token() == SyntaxKind::CloseBracketToken,
            ParsingContext::JSDocParameters
            | ParsingContext::Parameters
            | ParsingContext::RestProperties => {
                matches!(
                    self.token(),
                    SyntaxKind::CloseParenToken | SyntaxKind::CloseBracketToken
                )
            }
            ParsingContext::TypeArguments => self.token() != SyntaxKind::CommaToken,
            ParsingContext::HeritageClauses => {
                matches!(
                    self.token(),
                    SyntaxKind::OpenBraceToken | SyntaxKind::CloseBraceToken
                )
            }
            ParsingContext::JsxAttributes => {
                matches!(
                    self.token(),
                    SyntaxKind::GreaterThanToken | SyntaxKind::SlashToken
                )
            }
            ParsingContext::JsxChildren => {
                self.token() == SyntaxKind::LessThanToken
                    && self.look_ahead(|parser| {
                        parser.next_token();
                        parser.token() == SyntaxKind::SlashToken
                    })
            }
            ParsingContext::SourceElements | ParsingContext::JSDocComment => false,
        }
    }

    fn is_list_element(
        &mut self,
        context: ParsingContext,
        in_error_recovery: bool,
        incremental: bool,
    ) -> bool {
        if self.current_node(context, incremental).is_some() {
            return true;
        }
        match context {
            ParsingContext::SourceElements
            | ParsingContext::BlockStatements
            | ParsingContext::SwitchClauseStatements => {
                !(self.token() == SyntaxKind::SemicolonToken && in_error_recovery)
                    && self.is_start_of_statement()
            }
            ParsingContext::SwitchClauses => {
                matches!(
                    self.token(),
                    SyntaxKind::CaseKeyword | SyntaxKind::DefaultKeyword
                )
            }
            ParsingContext::TypeMembers => self.look_ahead(|parser| parser.is_type_member_start()),
            ParsingContext::ClassMembers => {
                self.look_ahead(|parser| parser.is_class_member_start())
                    || self.token() == SyntaxKind::SemicolonToken && !in_error_recovery
            }
            ParsingContext::EnumMembers => {
                self.token() == SyntaxKind::OpenBracketToken || self.is_literal_property_name()
            }
            ParsingContext::ObjectLiteralMembers => {
                matches!(
                    self.token(),
                    SyntaxKind::OpenBracketToken
                        | SyntaxKind::AsteriskToken
                        | SyntaxKind::DotDotDotToken
                        | SyntaxKind::DotToken
                ) || self.is_literal_property_name()
            }
            ParsingContext::RestProperties => self.is_literal_property_name(),
            ParsingContext::ObjectBindingElements => {
                matches!(
                    self.token(),
                    SyntaxKind::OpenBracketToken | SyntaxKind::DotDotDotToken
                ) || self.is_literal_property_name()
            }
            ParsingContext::ImportAttributes => self.is_import_attribute_name(),
            ParsingContext::HeritageClauseElement => {
                if self.token() == SyntaxKind::OpenBraceToken {
                    return self
                        .look_ahead(|parser| parser.is_valid_heritage_clause_object_literal());
                }
                if !in_error_recovery {
                    self.is_start_of_left_hand_side_expression()
                        && !self.is_heritage_clause_extends_or_implements_keyword()
                } else {
                    self.is_identifier() && !self.is_heritage_clause_extends_or_implements_keyword()
                }
            }
            ParsingContext::VariableDeclarations => {
                self.is_binding_identifier_or_private_identifier_or_pattern()
            }
            ParsingContext::ArrayBindingElements => {
                matches!(
                    self.token(),
                    SyntaxKind::CommaToken | SyntaxKind::DotDotDotToken
                ) || self.is_binding_identifier_or_private_identifier_or_pattern()
            }
            ParsingContext::TypeParameters => {
                matches!(
                    self.token(),
                    SyntaxKind::InKeyword | SyntaxKind::ConstKeyword
                ) || self.is_identifier()
            }
            ParsingContext::ArrayLiteralMembers => {
                matches!(self.token(), SyntaxKind::CommaToken | SyntaxKind::DotToken)
                    || self.token() == SyntaxKind::DotDotDotToken
                    || self.is_start_of_expression()
            }
            ParsingContext::ArgumentExpressions => {
                self.token() == SyntaxKind::DotDotDotToken || self.is_start_of_expression()
            }
            ParsingContext::Parameters => self.is_start_of_parameter(false),
            ParsingContext::JSDocParameters => self.is_start_of_parameter(true),
            ParsingContext::TypeArguments | ParsingContext::TupleElementTypes => {
                self.token() == SyntaxKind::CommaToken || self.is_start_of_type(false)
            }
            ParsingContext::HeritageClauses => self.is_heritage_clause(),
            ParsingContext::ImportOrExportSpecifiers => {
                if self.token() == SyntaxKind::FromKeyword
                    && self.look_ahead(|parser| {
                        parser.next_token();
                        parser.token() == SyntaxKind::StringLiteral
                    })
                {
                    return false;
                }
                self.token() == SyntaxKind::StringLiteral
                    || token_is_identifier_or_keyword(self.token())
            }
            ParsingContext::JsxAttributes => {
                token_is_identifier_or_keyword(self.token())
                    || self.token() == SyntaxKind::OpenBraceToken
            }
            ParsingContext::JsxChildren | ParsingContext::JSDocComment => true,
        }
    }

    fn abort_parsing_list_or_move_to_next_token(&mut self, context: ParsingContext) -> bool {
        self.parsing_context_error(context);
        if self.is_in_some_parsing_context() {
            return true;
        }
        self.record_token_skip(ParseTokenSkipSite::ListAbort);
        self.next_token();
        false
    }

    fn record_token_skip(&mut self, site: ParseTokenSkipSite) {
        let start = self.to_utf16(self.scanner.token_start());
        let end = self.to_utf16(self.scanner.pos());
        // A progress skip between source elements has no enclosing statement;
        // the skipped token then owns its retention across a top-level reparse.
        self.parse_recovery
            .actions
            .push(ParseRecoveryAction::TokenSkipped {
                token: self.token(),
                start,
                length: end.saturating_sub(start),
                statement_start: self.to_utf16(
                    self.recovery_statement_start
                        .unwrap_or(self.scanner.token_start()),
                ),
                site,
            });
    }

    fn is_in_some_parsing_context(&mut self) -> bool {
        for context in ParsingContext::ALL {
            if self.parsing_context & context.bit() != 0
                && (self.is_list_element(context, true, self.syntax_cursor.is_some())
                    || self.is_list_terminator(context))
            {
                return true;
            }
        }
        false
    }

    fn parsing_context_error(&mut self, context: ParsingContext) {
        match context {
            ParsingContext::SourceElements => {
                if self.token() == SyntaxKind::DefaultKeyword {
                    self.parse_error_at_current_token(
                        &gen::_0_expected,
                        &[&token_to_string(SyntaxKind::ExportKeyword)],
                    );
                } else {
                    self.parse_error_at_current_token(&gen::Declaration_or_statement_expected, &[]);
                }
            }
            ParsingContext::BlockStatements => {
                self.parse_error_at_current_token(&gen::Declaration_or_statement_expected, &[]);
            }
            ParsingContext::SwitchClauses => {
                self.parse_error_at_current_token(&gen::case_or_default_expected, &[]);
            }
            ParsingContext::SwitchClauseStatements => {
                self.parse_error_at_current_token(&gen::Statement_expected, &[]);
            }
            ParsingContext::RestProperties | ParsingContext::TypeMembers => {
                self.parse_error_at_current_token(&gen::Property_or_signature_expected, &[]);
            }
            ParsingContext::ClassMembers => {
                self.parse_error_at_current_token(
                    &gen::Unexpected_token_A_constructor_method_accessor_or_property_was_expected,
                    &[],
                );
            }
            ParsingContext::EnumMembers => {
                self.parse_error_at_current_token(&gen::Enum_member_expected, &[]);
            }
            ParsingContext::HeritageClauseElement => {
                self.parse_error_at_current_token(&gen::Expression_expected, &[]);
            }
            ParsingContext::VariableDeclarations => {
                if is_keyword(self.token()) {
                    self.parse_error_at_current_token(
                        &gen::_0_is_not_allowed_as_a_variable_declaration_name,
                        &[&token_to_string(self.token())],
                    );
                } else {
                    self.parse_error_at_current_token(&gen::Variable_declaration_expected, &[]);
                }
            }
            ParsingContext::ObjectBindingElements => {
                self.parse_error_at_current_token(
                    &gen::Property_destructuring_pattern_expected,
                    &[],
                );
            }
            ParsingContext::ArrayBindingElements => {
                self.parse_error_at_current_token(
                    &gen::Array_element_destructuring_pattern_expected,
                    &[],
                );
            }
            ParsingContext::ArgumentExpressions => {
                self.parse_error_at_current_token(&gen::Argument_expression_expected, &[]);
            }
            ParsingContext::ObjectLiteralMembers => {
                self.parse_error_at_current_token(&gen::Property_assignment_expected, &[]);
            }
            ParsingContext::ArrayLiteralMembers => {
                self.parse_error_at_current_token(&gen::Expression_or_comma_expected, &[]);
            }
            ParsingContext::JSDocParameters => {
                self.parse_error_at_current_token(&gen::Parameter_declaration_expected, &[]);
            }
            ParsingContext::Parameters => {
                if is_keyword(self.token()) {
                    self.parse_error_at_current_token(
                        &gen::_0_is_not_allowed_as_a_parameter_name,
                        &[&token_to_string(self.token())],
                    );
                } else {
                    self.parse_error_at_current_token(&gen::Parameter_declaration_expected, &[]);
                }
            }
            ParsingContext::TypeParameters => {
                self.parse_error_at_current_token(&gen::Type_parameter_declaration_expected, &[]);
            }
            ParsingContext::TypeArguments => {
                self.parse_error_at_current_token(&gen::Type_argument_expected, &[]);
            }
            ParsingContext::TupleElementTypes => {
                self.parse_error_at_current_token(&gen::Type_expected, &[]);
            }
            ParsingContext::HeritageClauses => {
                self.parse_error_at_current_token(&gen::Unexpected_token_expected, &[]);
            }
            ParsingContext::ImportOrExportSpecifiers => {
                if self.token() == SyntaxKind::FromKeyword {
                    self.parse_error_at_current_token(&gen::_0_expected, &[&"}"]);
                } else {
                    self.parse_error_at_current_token(&gen::Identifier_expected, &[]);
                }
            }
            ParsingContext::JsxAttributes
            | ParsingContext::JsxChildren
            | ParsingContext::JSDocComment => {
                self.parse_error_at_current_token(&gen::Identifier_expected, &[]);
            }
            ParsingContext::ImportAttributes => {
                self.parse_error_at_current_token(&gen::Identifier_or_string_literal_expected, &[]);
            }
        }
    }

    fn expected_comma_diagnostic(
        &self,
        context: ParsingContext,
    ) -> Option<&'static DiagnosticMessage> {
        if context == ParsingContext::EnumMembers {
            Some(&gen::An_enum_member_name_must_be_followed_by_a_or)
        } else {
            None
        }
    }

    fn is_variable_declarator_list_terminator(&self) -> bool {
        self.can_parse_semicolon()
            || matches!(self.token(), SyntaxKind::InKeyword | SyntaxKind::OfKeyword)
            || self.token() == SyntaxKind::EqualsGreaterThanToken
    }

    fn can_parse_semicolon(&self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::SemicolonToken | SyntaxKind::CloseBraceToken | SyntaxKind::EndOfFileToken
        ) || self.scanner.has_preceding_line_break()
    }

    fn is_literal_property_name(&self) -> bool {
        token_is_identifier_or_keyword(self.token())
            || matches!(
                self.token(),
                SyntaxKind::StringLiteral | SyntaxKind::NumericLiteral | SyntaxKind::BigIntLiteral
            )
    }

    fn is_import_attribute_name(&self) -> bool {
        token_is_identifier_or_keyword(self.token()) || self.token() == SyntaxKind::StringLiteral
    }

    fn is_valid_heritage_clause_object_literal(&mut self) -> bool {
        debug_assert_eq!(self.token(), SyntaxKind::OpenBraceToken);
        if self.next_token() == SyntaxKind::CloseBraceToken {
            let next = self.next_token();
            matches!(
                next,
                SyntaxKind::CommaToken
                    | SyntaxKind::OpenBraceToken
                    | SyntaxKind::ExtendsKeyword
                    | SyntaxKind::ImplementsKeyword
            )
        } else {
            true
        }
    }

    fn is_heritage_clause_extends_or_implements_keyword(&mut self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::ExtendsKeyword | SyntaxKind::ImplementsKeyword
        ) && self.look_ahead(|parser| {
            parser.next_token();
            parser.is_start_of_expression()
        })
    }

    fn is_heritage_clause(&self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::ExtendsKeyword | SyntaxKind::ImplementsKeyword
        )
    }

    fn is_binding_identifier_or_private_identifier_or_pattern(&self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::OpenBraceToken
                | SyntaxKind::OpenBracketToken
                | SyntaxKind::PrivateIdentifier
        ) || self.is_binding_identifier()
    }

    fn is_binding_identifier(&self) -> bool {
        self.token() == SyntaxKind::Identifier
            || self.token().value() > SyntaxKind::LastReservedWord.value()
    }

    /// tsc isIdentifier: contextual keywords count, reserved words do not.
    fn is_identifier(&self) -> bool {
        if self.token() == SyntaxKind::Identifier {
            return true;
        }
        if self.token() == SyntaxKind::YieldKeyword && self.in_yield_context() {
            return false;
        }
        if self.token() == SyntaxKind::AwaitKeyword && self.in_await_context() {
            return false;
        }
        self.token().value() > SyntaxKind::LastReservedWord.value()
    }

    fn is_identifier_or_keyword_or_literal(&self) -> bool {
        token_is_identifier_or_keyword(self.token())
            || matches!(
                self.token(),
                SyntaxKind::NumericLiteral | SyntaxKind::BigIntLiteral | SyntaxKind::StringLiteral
            )
    }

    /// tsc isTypeMemberStart. Advances the scanner; call under look_ahead.
    fn is_type_member_start(&mut self) -> bool {
        if matches!(
            self.token(),
            SyntaxKind::OpenParenToken
                | SyntaxKind::LessThanToken
                | SyntaxKind::GetKeyword
                | SyntaxKind::SetKeyword
        ) {
            return true;
        }
        let mut id_token = false;
        while self.is_modifier_kind(self.token()) {
            id_token = true;
            self.next_token();
        }
        if self.token() == SyntaxKind::OpenBracketToken {
            return true;
        }
        if self.is_literal_property_name() {
            id_token = true;
            self.next_token();
        }
        if id_token {
            return matches!(
                self.token(),
                SyntaxKind::OpenParenToken
                    | SyntaxKind::LessThanToken
                    | SyntaxKind::QuestionToken
                    | SyntaxKind::ColonToken
                    | SyntaxKind::CommaToken
            ) || self.can_parse_semicolon();
        }
        false
    }

    /// tsc isClassMemberStart. Advances the scanner; call under look_ahead.
    fn is_class_member_start(&mut self) -> bool {
        let mut id_token = None;
        if self.token() == SyntaxKind::AtToken {
            return true;
        }
        while self.is_modifier_kind(self.token()) {
            id_token = Some(self.token());
            if is_class_member_modifier(self.token()) {
                return true;
            }
            self.next_token();
        }
        if self.token() == SyntaxKind::AsteriskToken {
            return true;
        }
        if self.is_literal_property_name() {
            id_token = Some(self.token());
            self.next_token();
        }
        if self.token() == SyntaxKind::OpenBracketToken {
            return true;
        }
        if let Some(id_token) = id_token {
            if !is_keyword(id_token)
                || matches!(id_token, SyntaxKind::SetKeyword | SyntaxKind::GetKeyword)
            {
                return true;
            }
            match self.token() {
                SyntaxKind::OpenParenToken
                | SyntaxKind::LessThanToken
                | SyntaxKind::ExclamationToken
                | SyntaxKind::ColonToken
                | SyntaxKind::EqualsToken
                | SyntaxKind::QuestionToken => true,
                _ => self.can_parse_semicolon(),
            }
        } else {
            false
        }
    }

    fn is_start_of_parameter(&mut self, is_jsdoc_parameter: bool) -> bool {
        self.token() == SyntaxKind::DotDotDotToken
            || self.is_binding_identifier_or_private_identifier_or_pattern()
            || self.is_modifier_kind(self.token())
            || self.token() == SyntaxKind::AtToken
            || self.is_start_of_type(!is_jsdoc_parameter)
    }

    fn is_start_of_type(&mut self, in_start_of_parameter: bool) -> bool {
        match self.token() {
            SyntaxKind::AnyKeyword
            | SyntaxKind::UnknownKeyword
            | SyntaxKind::StringKeyword
            | SyntaxKind::NumberKeyword
            | SyntaxKind::BigIntKeyword
            | SyntaxKind::BooleanKeyword
            | SyntaxKind::ReadonlyKeyword
            | SyntaxKind::SymbolKeyword
            | SyntaxKind::UniqueKeyword
            | SyntaxKind::VoidKeyword
            | SyntaxKind::UndefinedKeyword
            | SyntaxKind::NullKeyword
            | SyntaxKind::ThisKeyword
            | SyntaxKind::TypeOfKeyword
            | SyntaxKind::NeverKeyword
            | SyntaxKind::OpenBraceToken
            | SyntaxKind::OpenBracketToken
            | SyntaxKind::LessThanToken
            | SyntaxKind::BarToken
            | SyntaxKind::AmpersandToken
            | SyntaxKind::NewKeyword
            | SyntaxKind::StringLiteral
            | SyntaxKind::NumericLiteral
            | SyntaxKind::BigIntLiteral
            | SyntaxKind::TrueKeyword
            | SyntaxKind::FalseKeyword
            | SyntaxKind::ObjectKeyword
            | SyntaxKind::AsteriskToken
            | SyntaxKind::QuestionToken
            | SyntaxKind::ExclamationToken
            | SyntaxKind::DotDotDotToken
            | SyntaxKind::InferKeyword
            | SyntaxKind::ImportKeyword
            | SyntaxKind::AssertsKeyword
            | SyntaxKind::NoSubstitutionTemplateLiteral
            | SyntaxKind::TemplateHead => true,
            SyntaxKind::FunctionKeyword => !in_start_of_parameter,
            SyntaxKind::MinusToken => {
                !in_start_of_parameter
                    && self.look_ahead(|parser| parser.next_token_is_numeric_or_big_int_literal())
            }
            SyntaxKind::OpenParenToken => {
                !in_start_of_parameter
                    && self.look_ahead(|parser| parser.is_start_of_parenthesized_or_function_type())
            }
            _ => self.is_identifier(),
        }
    }

    fn is_start_of_parenthesized_or_function_type(&mut self) -> bool {
        self.next_token();
        self.token() == SyntaxKind::CloseParenToken
            || self.is_start_of_parameter(false)
            || self.is_start_of_type(false)
    }

    fn next_token_is_numeric_or_big_int_literal(&mut self) -> bool {
        self.next_token();
        matches!(
            self.token(),
            SyntaxKind::NumericLiteral | SyntaxKind::BigIntLiteral
        )
    }

    fn is_start_of_left_hand_side_expression(&mut self) -> bool {
        if self.token() == SyntaxKind::ImportKeyword {
            return self.look_ahead(|parser| parser.next_token_is_open_paren_or_less_than_or_dot());
        }
        matches!(
            self.token(),
            SyntaxKind::ThisKeyword
                | SyntaxKind::SuperKeyword
                | SyntaxKind::NullKeyword
                | SyntaxKind::TrueKeyword
                | SyntaxKind::FalseKeyword
                | SyntaxKind::NumericLiteral
                | SyntaxKind::BigIntLiteral
                | SyntaxKind::StringLiteral
                | SyntaxKind::NoSubstitutionTemplateLiteral
                | SyntaxKind::TemplateHead
                | SyntaxKind::OpenParenToken
                | SyntaxKind::OpenBracketToken
                | SyntaxKind::OpenBraceToken
                | SyntaxKind::FunctionKeyword
                | SyntaxKind::ClassKeyword
                | SyntaxKind::NewKeyword
                | SyntaxKind::SlashToken
                | SyntaxKind::SlashEqualsToken
        ) || self.is_identifier()
    }

    fn next_token_is_open_paren_or_less_than_or_dot(&mut self) -> bool {
        matches!(
            self.next_token(),
            SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken | SyntaxKind::DotToken
        )
    }

    fn is_start_of_expression(&mut self) -> bool {
        if self.is_start_of_left_hand_side_expression() {
            return true;
        }

        matches!(
            self.token(),
            SyntaxKind::PlusToken
                | SyntaxKind::MinusToken
                | SyntaxKind::TildeToken
                | SyntaxKind::ExclamationToken
                | SyntaxKind::DeleteKeyword
                | SyntaxKind::TypeOfKeyword
                | SyntaxKind::VoidKeyword
                | SyntaxKind::PlusPlusToken
                | SyntaxKind::MinusMinusToken
                | SyntaxKind::LessThanToken
                | SyntaxKind::AwaitKeyword
                | SyntaxKind::YieldKeyword
                | SyntaxKind::PrivateIdentifier
                | SyntaxKind::AtToken
        ) || self.is_binary_operator()
            || self.is_identifier()
    }

    /// tsc isBinaryOperator: precedence-driven, with the DisallowIn guard —
    /// NOT the FirstBinaryOperator..LastBinaryOperator kind range, which
    /// also spans `?`, `:`, `=>`, and `@`.
    fn is_binary_operator(&self) -> bool {
        if self.in_disallow_in_context() && self.token() == SyntaxKind::InKeyword {
            return false;
        }
        get_binary_operator_precedence(self.token()) > 0
    }

    fn is_start_of_statement(&mut self) -> bool {
        match self.token() {
            SyntaxKind::ImportKeyword => {
                self.is_start_of_declaration()
                    || self
                        .look_ahead(|parser| parser.next_token_is_open_paren_or_less_than_or_dot())
            }
            SyntaxKind::AtToken
            | SyntaxKind::SemicolonToken
            | SyntaxKind::OpenBraceToken
            | SyntaxKind::VarKeyword
            | SyntaxKind::LetKeyword
            | SyntaxKind::UsingKeyword
            | SyntaxKind::FunctionKeyword
            | SyntaxKind::ClassKeyword
            | SyntaxKind::EnumKeyword
            | SyntaxKind::IfKeyword
            | SyntaxKind::DoKeyword
            | SyntaxKind::WhileKeyword
            | SyntaxKind::ForKeyword
            | SyntaxKind::ContinueKeyword
            | SyntaxKind::BreakKeyword
            | SyntaxKind::ReturnKeyword
            | SyntaxKind::WithKeyword
            | SyntaxKind::SwitchKeyword
            | SyntaxKind::ThrowKeyword
            | SyntaxKind::TryKeyword
            | SyntaxKind::DebuggerKeyword
            | SyntaxKind::CatchKeyword
            | SyntaxKind::FinallyKeyword => true,
            SyntaxKind::ConstKeyword | SyntaxKind::ExportKeyword => self.is_start_of_declaration(),
            SyntaxKind::AsyncKeyword
            | SyntaxKind::DeclareKeyword
            | SyntaxKind::InterfaceKeyword
            | SyntaxKind::ModuleKeyword
            | SyntaxKind::NamespaceKeyword
            | SyntaxKind::TypeKeyword
            | SyntaxKind::GlobalKeyword
            | SyntaxKind::DeferKeyword
            | SyntaxKind::SourceKeyword => true,
            SyntaxKind::AccessorKeyword
            | SyntaxKind::PublicKeyword
            | SyntaxKind::PrivateKeyword
            | SyntaxKind::ProtectedKeyword
            | SyntaxKind::StaticKeyword
            | SyntaxKind::ReadonlyKeyword => {
                self.is_start_of_declaration()
                    || !self.look_ahead(|parser| {
                        parser.next_token_is_identifier_or_keyword_on_same_line()
                    })
            }
            _ => self.is_start_of_expression(),
        }
    }

    fn is_modifier_kind(&self, kind: SyntaxKind) -> bool {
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
                | SyntaxKind::PrivateKeyword
                | SyntaxKind::ProtectedKeyword
                | SyntaxKind::PublicKeyword
                | SyntaxKind::ReadonlyKeyword
                | SyntaxKind::StaticKeyword
                | SyntaxKind::OutKeyword
                | SyntaxKind::OverrideKeyword
        )
    }

    fn parse_statement(&mut self) -> NodeId {
        match self.token() {
            SyntaxKind::SemicolonToken => self.parse_empty_statement(),
            SyntaxKind::OpenBraceToken => self.parse_block(false, None),
            SyntaxKind::VarKeyword => self.parse_variable_statement(self.node_pos(), None),
            SyntaxKind::LetKeyword if self.is_let_declaration() => {
                self.parse_variable_statement(self.node_pos(), None)
            }
            SyntaxKind::AwaitKeyword if self.is_await_using_declaration() => {
                self.parse_variable_statement(self.node_pos(), None)
            }
            SyntaxKind::UsingKeyword if self.is_using_declaration() => {
                self.parse_variable_statement(self.node_pos(), None)
            }
            SyntaxKind::FunctionKeyword => self.parse_function_declaration(self.node_pos(), None),
            SyntaxKind::ClassKeyword => self.parse_class_declaration(self.node_pos(), None),
            SyntaxKind::IfKeyword => self.parse_if_statement(),
            SyntaxKind::DoKeyword => self.parse_do_statement(),
            SyntaxKind::WhileKeyword => self.parse_while_statement(),
            SyntaxKind::ForKeyword => self.parse_for_or_for_in_or_for_of_statement(),
            SyntaxKind::ContinueKeyword => self.parse_break_or_continue_statement(false),
            SyntaxKind::BreakKeyword => self.parse_break_or_continue_statement(true),
            SyntaxKind::ReturnKeyword => self.parse_return_statement(),
            SyntaxKind::WithKeyword => self.parse_with_statement(),
            SyntaxKind::SwitchKeyword => self.parse_switch_statement(),
            SyntaxKind::ThrowKeyword => self.parse_throw_statement(),
            SyntaxKind::TryKeyword | SyntaxKind::CatchKeyword | SyntaxKind::FinallyKeyword => {
                self.parse_try_statement()
            }
            SyntaxKind::DebuggerKeyword => self.parse_debugger_statement(),
            SyntaxKind::AtToken => self.parse_declaration(),
            SyntaxKind::AsyncKeyword
            | SyntaxKind::InterfaceKeyword
            | SyntaxKind::TypeKeyword
            | SyntaxKind::ModuleKeyword
            | SyntaxKind::NamespaceKeyword
            | SyntaxKind::DeclareKeyword
            | SyntaxKind::ConstKeyword
            | SyntaxKind::EnumKeyword
            | SyntaxKind::ExportKeyword
            | SyntaxKind::ImportKeyword
            | SyntaxKind::PrivateKeyword
            | SyntaxKind::ProtectedKeyword
            | SyntaxKind::PublicKeyword
            | SyntaxKind::AbstractKeyword
            | SyntaxKind::AccessorKeyword
            | SyntaxKind::StaticKeyword
            | SyntaxKind::ReadonlyKeyword
            | SyntaxKind::GlobalKeyword
                if self.is_start_of_declaration() =>
            {
                self.parse_declaration()
            }
            _ => self.parse_expression_or_labeled_statement(),
        }
    }

    /// tsc parseDeclaration.
    fn parse_declaration(&mut self) -> NodeId {
        let pos = self.node_pos();
        let modifiers = self.parse_modifiers(true, false, false);
        if self.modifiers_contain(modifiers, SyntaxKind::DeclareKeyword) {
            self.mark_modifiers_ambient(modifiers);
            self.do_in_context(NodeFlags::AMBIENT, NodeFlags::NONE, |parser| {
                parser.parse_declaration_worker(pos, modifiers)
            })
        } else {
            self.parse_declaration_worker(pos, modifiers)
        }
    }

    fn mark_modifiers_ambient(&mut self, modifiers: Option<crate::NodeArrayId>) {
        if let Some(list) = modifiers {
            let nodes = self.arena.node_array(list).nodes.to_vec();
            for modifier in nodes {
                self.arena.node_mut_preserving_kind(modifier).flags |= NodeFlags::AMBIENT.bits();
            }
        }
    }

    fn parse_declaration_worker(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        match self.token() {
            SyntaxKind::VarKeyword
            | SyntaxKind::LetKeyword
            | SyntaxKind::ConstKeyword
            | SyntaxKind::UsingKeyword => {
                return self.parse_variable_statement(pos, modifiers);
            }
            SyntaxKind::AwaitKeyword if self.is_await_using_declaration() => {
                return self.parse_variable_statement(pos, modifiers);
            }
            SyntaxKind::FunctionKeyword => return self.parse_function_declaration(pos, modifiers),
            SyntaxKind::ClassKeyword => return self.parse_class_declaration(pos, modifiers),
            SyntaxKind::InterfaceKeyword => {
                return self.parse_interface_declaration(pos, modifiers);
            }
            SyntaxKind::TypeKeyword => return self.parse_type_alias_declaration(pos, modifiers),
            SyntaxKind::EnumKeyword => return self.parse_enum_declaration(pos, modifiers),
            SyntaxKind::GlobalKeyword
            | SyntaxKind::ModuleKeyword
            | SyntaxKind::NamespaceKeyword => {
                return self.parse_module_declaration(pos, modifiers);
            }
            SyntaxKind::ImportKeyword => {
                return self.parse_import_declaration_or_import_equals_declaration(pos, modifiers);
            }
            SyntaxKind::ExportKeyword => {
                self.next_token();
                return match self.token() {
                    SyntaxKind::DefaultKeyword | SyntaxKind::EqualsToken => {
                        self.parse_export_assignment(pos, modifiers)
                    }
                    SyntaxKind::AsKeyword => {
                        self.parse_namespace_export_declaration(pos, modifiers)
                    }
                    _ => self.parse_export_declaration(pos, modifiers),
                };
            }
            _ => {}
        }
        // tsc returns undefined when nothing was parsed and there are no
        // modifiers; isStartOfDeclaration makes that unreachable, so always
        // recover with the MissingDeclaration node.
        let missing = self.create_missing_node(
            SyntaxKind::MissingDeclaration,
            true,
            Some(&gen::Declaration_expected),
            &[],
        );
        self.arena.node_mut_preserving_kind(missing).pos = pos as u32;
        if let Some(mut data) = self.arena.node(missing).as_missing_declaration() {
            data.modifiers = modifiers;
            self.arena
                .set_data(missing, NodeData::MissingDeclaration(data));
            self.attach_children(missing);
        }
        missing
    }

    fn parse_function_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let saved_await_context = self.in_await_context();
        self.parse_expected(SyntaxKind::FunctionKeyword, None);
        let asterisk_token = self.parse_optional_token(SyntaxKind::AsteriskToken);
        // `export default function` may omit the name.
        let name = if self.modifiers_contain(modifiers, SyntaxKind::DefaultKeyword) {
            if self.is_binding_identifier() {
                Some(self.parse_binding_identifier())
            } else {
                None
            }
        } else {
            Some(self.parse_binding_identifier())
        };
        let is_generator = asterisk_token.is_some();
        let is_async = self.modifiers_contain(modifiers, SyntaxKind::AsyncKeyword);
        let type_parameters = self.parse_type_parameters();
        if self.modifiers_contain(modifiers, SyntaxKind::ExportKeyword) {
            self.set_await_context(true);
        }
        let parameters = self.parse_parameters(is_generator, is_async);
        let r#type = self.parse_return_type(SyntaxKind::ColonToken, false);
        let body = self.parse_function_block_or_semicolon(
            is_generator,
            is_async,
            false,
            Some(&gen::or_expected),
        );
        self.set_await_context(saved_await_context);
        self.count_export_twins(modifiers, 1);
        self.finish_node_data(
            NodeData::FunctionDeclaration(FunctionDeclarationData {
                modifiers,
                asterisk_token,
                name,
                r#type,
                type_parameters,
                parameters: Some(parameters),
                body,
            }),
            pos,
        )
    }

    fn parse_constructor_name(&mut self) -> bool {
        if self.token() == SyntaxKind::ConstructorKeyword {
            return self.parse_expected(SyntaxKind::ConstructorKeyword, None);
        }
        if self.token() == SyntaxKind::StringLiteral
            && self.look_ahead(|parser| parser.next_token()) == SyntaxKind::OpenParenToken
        {
            return self.try_parse(|parser| {
                let literal = parser.parse_string_literal();
                // tsgo tryParseConstructorDeclaration reads TokenValue and
                // advances the scanner without allocating this literal.
                parser.arena.count_non_tsgo_nodes(1);
                match parser.arena.node(literal).data() {
                    NodeData::StringLiteral(data) => parser.arena.text(data.text) == b"constructor",
                    _ => false,
                }
            });
        }
        false
    }

    fn try_parse_constructor_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> Option<NodeId> {
        self.try_parse(|parser| {
            if !parser.parse_constructor_name() {
                return None;
            }
            let type_parameters = parser.parse_type_parameters();
            let parameters = parser.parse_parameters(false, false);
            let r#type = parser.parse_return_type(SyntaxKind::ColonToken, false);
            let body = parser.parse_function_block_or_semicolon(
                false,
                false,
                false,
                Some(&gen::or_expected),
            );
            Some(parser.finish_node_data(
                NodeData::Constructor(ConstructorData {
                    modifiers,
                    name: None,
                    r#type,
                    type_parameters,
                    parameters: Some(parameters),
                    body,
                }),
                pos,
            ))
        })
    }

    fn parse_property_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
        name: NodeId,
        question_token: Option<NodeId>,
    ) -> NodeId {
        let exclamation_token =
            if question_token.is_none() && !self.scanner.has_preceding_line_break() {
                self.parse_optional_token(SyntaxKind::ExclamationToken)
            } else {
                None
            };
        let r#type = self.parse_type_annotation();
        let initializer = self.do_in_context(
            NodeFlags::NONE,
            NodeFlags::from_bits(
                NodeFlags::YIELD_CONTEXT.bits()
                    | NodeFlags::AWAIT_CONTEXT.bits()
                    | NodeFlags::DISALLOW_IN_CONTEXT.bits(),
            ),
            |parser| parser.parse_initializer(),
        );
        self.parse_semicolon_after_property_name(name, r#type, initializer);
        self.finish_node_data(
            NodeData::PropertyDeclaration(PropertyDeclarationData {
                modifiers,
                name: Some(name),
                question_token,
                exclamation_token,
                r#type,
                initializer,
            }),
            pos,
        )
    }

    fn parse_property_or_method_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let asterisk_token = self.parse_optional_token(SyntaxKind::AsteriskToken);
        let name = self.parse_property_name();
        let question_token = self.parse_optional_token(SyntaxKind::QuestionToken);
        if asterisk_token.is_some()
            || matches!(
                self.token(),
                SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
            )
        {
            return self.parse_method_declaration(
                pos,
                modifiers,
                asterisk_token,
                name,
                question_token,
                None,
                Some(&gen::or_expected),
            );
        }
        self.parse_property_declaration(pos, modifiers, name, question_token)
    }

    fn parse_class_static_block_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        self.parse_expected(SyntaxKind::StaticKeyword, None);
        let body = self.parse_class_static_block_body();
        self.finish_node_data(
            NodeData::ClassStaticBlockDeclaration(ClassStaticBlockDeclarationData {
                modifiers,
                body: Some(body),
            }),
            pos,
        )
    }

    fn parse_class_static_block_body(&mut self) -> NodeId {
        let saved_yield_context = self.in_yield_context();
        let saved_await_context = self.in_await_context();
        self.set_yield_context(false);
        self.set_await_context(true);
        let body = self.parse_block(false, None);
        self.set_yield_context(saved_yield_context);
        self.set_await_context(saved_await_context);
        body
    }

    fn parse_class_element(&mut self) -> NodeId {
        let pos = self.node_pos();
        if self.token() == SyntaxKind::SemicolonToken {
            self.next_token();
            return self.finish_kind_only_node(SyntaxKind::SemicolonClassElement, pos);
        }
        let modifiers = self.parse_modifiers(true, true, true);
        if self.token() == SyntaxKind::StaticKeyword
            && self.look_ahead(|parser| parser.next_token_is_open_brace())
        {
            return self.parse_class_static_block_declaration(pos, modifiers);
        }
        if self.parse_contextual_modifier(SyntaxKind::GetKeyword) {
            return self.parse_accessor_declaration(pos, modifiers, SyntaxKind::GetAccessor, false);
        }
        if self.parse_contextual_modifier(SyntaxKind::SetKeyword) {
            return self.parse_accessor_declaration(pos, modifiers, SyntaxKind::SetAccessor, false);
        }
        if self.token() == SyntaxKind::ConstructorKeyword
            || self.token() == SyntaxKind::StringLiteral
        {
            if let Some(constructor) = self.try_parse_constructor_declaration(pos, modifiers) {
                return constructor;
            }
        }
        if self.is_index_signature() {
            return self.parse_index_signature_declaration(pos, modifiers);
        }
        if token_is_identifier_or_keyword(self.token())
            || matches!(
                self.token(),
                SyntaxKind::StringLiteral
                    | SyntaxKind::NumericLiteral
                    | SyntaxKind::BigIntLiteral
                    | SyntaxKind::AsteriskToken
                    | SyntaxKind::OpenBracketToken
            )
        {
            if self.modifiers_contain(modifiers, SyntaxKind::DeclareKeyword) {
                self.mark_modifiers_ambient(modifiers);
                return self.do_in_context(NodeFlags::AMBIENT, NodeFlags::NONE, |parser| {
                    parser.parse_property_or_method_declaration(pos, modifiers)
                });
            }
            return self.parse_property_or_method_declaration(pos, modifiers);
        }
        if modifiers.is_some() {
            let name = self.create_missing_node(
                SyntaxKind::Identifier,
                true,
                Some(&gen::Declaration_expected),
                &[],
            );
            return self.parse_property_declaration(pos, modifiers, name, None);
        }
        // tsc Debug.fail: isClassMemberStart vetted the lookahead.
        debug_assert!(
            false,
            "should not have attempted to parse class member declaration"
        );
        let name = self.create_missing_node(
            SyntaxKind::Identifier,
            true,
            Some(&gen::Declaration_expected),
            &[],
        );
        self.parse_property_declaration(pos, None, name, None)
    }

    fn parse_class_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_class_declaration_or_expression(pos, None, false)
    }

    fn parse_class_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        self.parse_class_declaration_or_expression(pos, modifiers, true)
    }

    fn parse_class_declaration_or_expression(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
        is_declaration: bool,
    ) -> NodeId {
        let saved_await_context = self.in_await_context();
        let saved_has_await_identifier = self.statement_has_await_identifier;
        self.parse_expected(SyntaxKind::ClassKeyword, None);
        let name = self.parse_name_of_class_declaration_or_expression();
        let type_parameters = self.parse_type_parameters();
        // tsgo parseClassDeclarationOrExpression (parser.go:1753-1759): only
        // an exported class among the source elements, outside a block or a
        // switch clause (a namespace body is a block), takes the await
        // context of a module's top level.
        if self.modifiers_contain(modifiers, SyntaxKind::ExportKeyword)
            && self.parsing_context & ParsingContext::SourceElements.bit() != 0
            && self.parsing_context
                & (ParsingContext::BlockStatements.bit()
                    | ParsingContext::SwitchClauseStatements.bit())
                == 0
        {
            self.set_await_context(true);
        }
        let heritage_clauses = self.parse_heritage_clauses(false);
        let members = if self.parse_expected(SyntaxKind::OpenBraceToken, None) {
            let members = self.parse_class_members();
            self.parse_expected(SyntaxKind::CloseBraceToken, None);
            members
        } else {
            self.arena.missing_array(self.node_pos())
        };
        self.set_await_context(saved_await_context);
        if self.modifiers_contain(modifiers, SyntaxKind::DeclareKeyword) {
            self.statement_has_await_identifier = saved_has_await_identifier;
        }
        if is_declaration {
            self.count_export_twins(modifiers, 1);
        }
        let data = if is_declaration {
            NodeData::ClassDeclaration(ClassDeclarationData {
                modifiers,
                name,
                type_parameters,
                heritage_clauses,
                members: Some(members),
            })
        } else {
            NodeData::ClassExpression(ClassExpressionData {
                modifiers,
                name,
                type_parameters,
                heritage_clauses,
                members: Some(members),
            })
        };
        self.finish_node_data(data, pos)
    }

    fn parse_name_of_class_declaration_or_expression(&mut self) -> Option<NodeId> {
        if self.is_binding_identifier() && !self.is_implements_clause() {
            let saved_has_await_identifier = self.statement_has_await_identifier;
            let id = self.parse_identifier();
            self.statement_has_await_identifier = saved_has_await_identifier;
            Some(id)
        } else {
            None
        }
    }

    fn is_implements_clause(&mut self) -> bool {
        self.token() == SyntaxKind::ImplementsKeyword
            && self.look_ahead(|parser| {
                parser.next_token();
                token_is_identifier_or_keyword(parser.token())
            })
    }

    fn parse_heritage_clauses(&mut self, is_interface: bool) -> Option<crate::NodeArrayId> {
        if self.is_heritage_clause() {
            Some(self.parse_list(ParsingContext::HeritageClauses, |parser| {
                Some(parser.parse_heritage_clause(is_interface))
            }))
        } else {
            None
        }
    }

    /// tsc parseHeritageClause.
    fn parse_heritage_clause(&mut self, is_interface: bool) -> NodeId {
        let pos = self.node_pos();
        let token = self.token();
        debug_assert!(matches!(
            token,
            SyntaxKind::ExtendsKeyword | SyntaxKind::ImplementsKeyword
        ));
        self.next_token();
        let types = self.parse_delimited_list(
            ParsingContext::HeritageClauseElement,
            |parser| {
                let element = parser.parse_expression_with_type_arguments();
                if (is_interface && token == SyntaxKind::ExtendsKeyword)
                    || (!is_interface && token == SyntaxKind::ImplementsKeyword)
                {
                    if let NodeData::ExpressionWithTypeArguments(data) =
                        parser.arena.node(element).data()
                    {
                        if let Some(count) = data
                            .expression
                            .and_then(|expression| parser.heritage_type_allocations(expression))
                        {
                            parser.arena.count_dropped_nodes(count + 1);
                        }
                    }
                }
                Some(element)
            },
            false,
        );
        self.finish_node_data(
            NodeData::HeritageClause(HeritageClauseData {
                token,
                types: Some(types),
            }),
            pos,
        )
    }

    // tsgo converts valid type heritage expressions into a TypeReference and
    // one QualifiedName per property access. Keep our existing AST, but count
    // those factory allocations for checker association.
    fn heritage_type_allocations(&self, expression: NodeId) -> Option<usize> {
        let node = self.arena.node(expression);
        if node.kind == SyntaxKind::Identifier && self.node_is_present(expression) {
            return Some(0);
        }
        if NodeFlags::from_bits(node.flags).contains(NodeFlags::OPTIONAL_CHAIN) {
            return None;
        }
        if let NodeData::PropertyAccessExpression(data) = node.data() {
            if data.name.is_some_and(|name| self.node_is_present(name)) {
                return data
                    .expression
                    .and_then(|base| self.heritage_type_allocations(base))
                    .map(|count| count + 1);
            }
        }
        None
    }

    fn parse_expression_with_type_arguments(&mut self) -> NodeId {
        let pos = self.node_pos();
        let expression = self.parse_left_hand_side_expression_or_higher();
        if self.arena.node(expression).kind == SyntaxKind::ExpressionWithTypeArguments {
            return expression;
        }
        let type_arguments = self.try_parse_type_arguments();
        self.finish_node_data(
            NodeData::ExpressionWithTypeArguments(ExpressionWithTypeArgumentsData {
                expression: Some(expression),
                type_arguments,
            }),
            pos,
        )
    }

    fn parse_class_members(&mut self) -> crate::NodeArrayId {
        self.parse_list(ParsingContext::ClassMembers, |parser| {
            Some(parser.parse_class_element())
        })
    }

    fn parse_interface_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        self.parse_expected(SyntaxKind::InterfaceKeyword, None);
        let name = self.parse_identifier_or_missing();
        let type_parameters = self.parse_type_parameters();
        let heritage_clauses = self.parse_heritage_clauses(true);
        let members = self.parse_object_type_members();
        self.count_export_twins(modifiers, 1);
        self.finish_node_data(
            NodeData::InterfaceDeclaration(InterfaceDeclarationData {
                modifiers,
                name: Some(name),
                type_parameters,
                heritage_clauses,
                members: Some(members),
            }),
            pos,
        )
    }

    fn parse_type_alias_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        self.parse_expected(SyntaxKind::TypeKeyword, None);
        if self.scanner.has_preceding_line_break() {
            self.parse_error_at_current_token(&gen::Line_break_not_permitted_here, &[]);
        }
        let name = self.parse_identifier_or_missing();
        let type_parameters = self.parse_type_parameters();
        self.parse_expected(SyntaxKind::EqualsToken, None);
        let r#type = if self.token() == SyntaxKind::IntrinsicKeyword {
            match self.try_parse(|parser| parser.parse_keyword_and_no_dot()) {
                Some(node) => node,
                None => self.parse_type(),
            }
        } else {
            self.parse_type()
        };
        self.parse_semicolon();
        self.count_export_twins(modifiers, 1);
        self.finish_node_data(
            NodeData::TypeAliasDeclaration(TypeAliasDeclarationData {
                modifiers,
                name: Some(name),
                r#type: Some(r#type),
                type_parameters,
            }),
            pos,
        )
    }

    fn parse_enum_member(&mut self) -> NodeId {
        let pos = self.node_pos();
        let name = self.parse_property_name();
        let initializer = self.allow_in(|parser| parser.parse_initializer());
        self.finish_node_data(
            NodeData::EnumMember(EnumMemberData {
                name: Some(name),
                initializer,
            }),
            pos,
        )
    }

    fn parse_enum_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let saved_has_await_identifier = self.statement_has_await_identifier;
        self.parse_expected(SyntaxKind::EnumKeyword, None);
        let name = self.parse_identifier_or_missing();
        let members = if self.parse_expected(SyntaxKind::OpenBraceToken, None) {
            let members = self.do_in_context(
                NodeFlags::NONE,
                NodeFlags::from_bits(
                    NodeFlags::YIELD_CONTEXT.bits() | NodeFlags::AWAIT_CONTEXT.bits(),
                ),
                |parser| {
                    parser.parse_delimited_list(
                        ParsingContext::EnumMembers,
                        |parser| Some(parser.parse_enum_member()),
                        false,
                    )
                },
            );
            self.parse_expected(SyntaxKind::CloseBraceToken, None);
            members
        } else {
            self.arena.missing_array(self.node_pos())
        };
        self.statement_has_await_identifier = saved_has_await_identifier;
        self.count_export_twins(modifiers, 1);
        self.finish_node_data(
            NodeData::EnumDeclaration(EnumDeclarationData {
                modifiers,
                name: Some(name),
                members: Some(members),
            }),
            pos,
        )
    }

    fn parse_module_block(&mut self) -> NodeId {
        let pos = self.node_pos();
        let statements = if self.parse_expected(SyntaxKind::OpenBraceToken, None) {
            let statements = self.parse_list_with_module_candidates(
                ParsingContext::BlockStatements,
                true,
                |parser| Some(parser.parse_statement()),
            );
            self.parse_expected(SyntaxKind::CloseBraceToken, None);
            statements
        } else {
            self.arena.missing_array(self.node_pos())
        };
        self.finish_node_data(
            NodeData::ModuleBlock(ModuleBlockData {
                statements: Some(statements),
            }),
            pos,
        )
    }

    /// tsc parseModuleOrNamespaceDeclaration: `namespace a.b.c` desugars into
    /// nested module declarations via the recursive dotted-name walk.
    fn parse_module_or_namespace_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
        flags: NodeFlags,
    ) -> NodeId {
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let namespace_flag = flags.bits() & NodeFlags::NAMESPACE.bits();
        let name = if flags.bits() & NodeFlags::NESTED_NAMESPACE.bits() != 0 {
            self.parse_identifier_name(None)
        } else {
            self.parse_identifier_or_missing()
        };
        let body = if self.parse_optional(SyntaxKind::DotToken) {
            // tsgo allocates an implicit export modifier for each nested
            // namespace; this AST represents it with NESTED_NAMESPACE.
            self.arena.count_dropped_nodes(1);
            let nested_pos = self.node_pos();
            let nested_flags =
                NodeFlags::from_bits(NodeFlags::NESTED_NAMESPACE.bits() | namespace_flag);
            self.parse_module_or_namespace_declaration(nested_pos, None, nested_flags)
        } else {
            self.parse_module_block()
        };
        self.statement_has_await_identifier = saved_has_await_identifier;
        // The inner names of `namespace a.b` are exported
        // (getSyntacticModifierFlagsNoCache).
        if flags.intersects(NodeFlags::NESTED_NAMESPACE) {
            self.arena.add_symbol_bound(1);
        } else {
            self.count_export_twins(modifiers, 1);
        }
        self.finish_node_with_flags(
            NodeData::ModuleDeclaration(ModuleDeclarationData {
                modifiers,
                name: Some(name),
                attributes: None,
                body: Some(body),
            }),
            pos,
            flags,
        )
    }

    fn parse_ambient_external_module_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let mut flags = NodeFlags::NONE;
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let global = self.token() == SyntaxKind::GlobalKeyword;
        let name = if global {
            flags |= NodeFlags::GLOBAL_AUGMENTATION;
            self.parse_identifier_or_missing()
        } else {
            self.parse_string_literal()
        };
        // tsgo (parser.go:2230-2233): an ambient module, not `global`, may
        // declare its import attributes type.
        let attributes = (!global && self.parse_optional(SyntaxKind::WithKeyword))
            .then(|| self.parse_type_literal());
        let body = if self.token() == SyntaxKind::OpenBraceToken {
            Some(self.parse_module_block())
        } else {
            self.parse_semicolon();
            None
        };
        self.statement_has_await_identifier = saved_has_await_identifier;
        self.count_export_twins(modifiers, 1);
        self.finish_node_with_flags(
            NodeData::ModuleDeclaration(ModuleDeclarationData {
                modifiers,
                name: Some(name),
                attributes,
                body,
            }),
            pos,
            flags,
        )
    }

    fn parse_module_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        if self.token() == SyntaxKind::GlobalKeyword {
            return self.parse_ambient_external_module_declaration(pos, modifiers);
        }
        let mut flags = NodeFlags::NONE;
        if self.parse_optional(SyntaxKind::NamespaceKeyword) {
            flags |= NodeFlags::NAMESPACE;
        } else {
            self.parse_expected(SyntaxKind::ModuleKeyword, None);
            if self.token() == SyntaxKind::StringLiteral {
                return self.parse_ambient_external_module_declaration(pos, modifiers);
            }
        }
        self.parse_module_or_namespace_declaration(pos, modifiers, flags)
    }

    fn is_external_module_reference(&mut self) -> bool {
        self.token() == SyntaxKind::RequireKeyword
            && self.look_ahead(|parser| parser.next_token_is_open_paren())
    }

    fn next_token_is_open_paren(&mut self) -> bool {
        self.next_token() == SyntaxKind::OpenParenToken
    }

    fn parse_namespace_export_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        self.parse_expected(SyntaxKind::AsKeyword, None);
        self.parse_expected(SyntaxKind::NamespaceKeyword, None);
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let name = self.parse_identifier_or_missing();
        self.statement_has_await_identifier = saved_has_await_identifier;
        self.parse_semicolon();
        self.finish_node_data(
            NodeData::NamespaceExportDeclaration(NamespaceExportDeclarationData {
                modifiers,
                name: Some(name),
            }),
            pos,
        )
    }

    fn identifier_text_is(&self, id: Option<NodeId>, text: &str) -> bool {
        id.is_some_and(|id| match &self.arena.node(id).data() {
            NodeData::Identifier(data) => data.escaped_text == text,
            _ => false,
        })
    }

    /// tsc parseImportDeclarationOrImportEqualsDeclaration.
    fn parse_import_declaration_or_import_equals_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        self.parse_expected(SyntaxKind::ImportKeyword, None);
        let after_import_pos = self.scanner.full_start_pos();
        // The import is always parsed in an Await context: nothing in it
        // marks the statement for a reparse.
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let phase_modifier_candidate = self.current_import_phase_modifier();
        let mut identifier = if self.is_identifier() {
            Some(self.parse_identifier())
        } else {
            None
        };
        let mut phase_modifier = None;
        if self.identifier_text_is(identifier, "type")
            && (self.token() != SyntaxKind::FromKeyword
                || self.is_identifier()
                    && self
                        .look_ahead(|parser| parser.next_token_is_from_keyword_or_equals_token()))
            && (self.is_identifier()
                || self.token_after_import_definitely_produces_import_declaration())
        {
            phase_modifier = Some(SyntaxKind::TypeKeyword);
            identifier = if self.is_identifier() {
                Some(self.parse_identifier())
            } else {
                None
            };
        } else if identifier.is_some()
            && phase_modifier_candidate.is_some()
            && self.should_parse_import_phase_modifier()
        {
            phase_modifier = phase_modifier_candidate;
            identifier = if self.is_identifier() {
                Some(self.parse_identifier())
            } else {
                None
            };
        }
        if let Some(identifier) = identifier {
            if self.token_after_imported_identifier_allows_import_equals_declaration()
                && !matches!(
                    phase_modifier,
                    Some(SyntaxKind::DeferKeyword | SyntaxKind::SourceKeyword)
                )
            {
                let import_equals = self.parse_import_equals_declaration(
                    pos,
                    modifiers,
                    identifier,
                    phase_modifier == Some(SyntaxKind::TypeKeyword),
                );
                self.statement_has_await_identifier = saved_has_await_identifier;
                return import_equals;
            }
        }
        let import_clause =
            self.try_parse_import_clause(identifier, after_import_pos, phase_modifier, false);
        self.statement_has_await_identifier = saved_has_await_identifier;
        let module_specifier = self.parse_module_specifier();
        let attributes = self.try_parse_import_attributes();
        self.parse_semicolon();
        self.finish_node_data(
            NodeData::ImportDeclaration(ImportDeclarationData {
                modifiers,
                import_clause,
                module_specifier: Some(module_specifier),
                attributes,
            }),
            pos,
        )
    }

    fn next_token_is_string_literal(&mut self) -> bool {
        self.next_token() == SyntaxKind::StringLiteral
    }

    fn next_token_is_from_keyword_or_equals_token(&mut self) -> bool {
        self.next_token();
        matches!(
            self.token(),
            SyntaxKind::FromKeyword | SyntaxKind::EqualsToken
        )
    }

    fn token_after_import_definitely_produces_import_declaration(&self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::AsteriskToken | SyntaxKind::OpenBraceToken
        )
    }

    /// tsc shouldParseImportPhaseModifier.
    fn should_parse_import_phase_modifier(&mut self) -> bool {
        match self.token() {
            SyntaxKind::CommaToken | SyntaxKind::EqualsToken => false,
            SyntaxKind::FromKeyword => {
                !self.look_ahead(|parser| parser.next_token_is_string_literal())
            }
            _ => true,
        }
    }

    /// tsc currentImportPhaseModifier: by the token's source text, so an
    /// escaped `defer` or `source` is no phase.
    fn current_import_phase_modifier(&self) -> Option<SyntaxKind> {
        match self.scanner.token_text() {
            "defer" => Some(SyntaxKind::DeferKeyword),
            "source" => Some(SyntaxKind::SourceKeyword),
            _ => None,
        }
    }

    fn token_after_imported_identifier_allows_import_equals_declaration(&self) -> bool {
        !matches!(
            self.token(),
            SyntaxKind::CommaToken | SyntaxKind::FromKeyword
        )
    }

    /// tsc-port: tryParseImportClause @6.0.3
    /// tsc-hash: 8fc1b85a1cfcb6b20569b117c2b944d0dbeced18e4c61c8242fcd612633ee931
    /// tsc-span: _tsc.js:34455-34464
    /// d2: d2:2a21c9ee0e681c8aa3284e2f8f2bc64eb0b80dd475e01bb73088b9827ca56a55
    fn try_parse_import_clause(
        &mut self,
        identifier: Option<NodeId>,
        pos: usize,
        phase_modifier: Option<SyntaxKind>,
        skip_jsdoc_leading_asterisks: bool,
    ) -> Option<NodeId> {
        if identifier.is_some()
            || matches!(
                self.token(),
                SyntaxKind::AsteriskToken | SyntaxKind::OpenBraceToken
            )
        {
            let import_clause = self.parse_import_clause(
                identifier,
                pos,
                phase_modifier,
                skip_jsdoc_leading_asterisks,
            );
            self.parse_expected(SyntaxKind::FromKeyword, None);
            Some(import_clause)
        } else if matches!(
            phase_modifier,
            Some(SyntaxKind::DeferKeyword | SyntaxKind::SourceKeyword)
        ) {
            Some(self.finish_node_data(
                NodeData::ImportClause(ImportClauseData {
                    is_type_only: false,
                    phase_modifier,
                    name: None,
                    named_bindings: None,
                }),
                pos,
            ))
        } else {
            None
        }
    }

    fn parse_import_clause(
        &mut self,
        identifier: Option<NodeId>,
        pos: usize,
        phase_modifier: Option<SyntaxKind>,
        skip_jsdoc_leading_asterisks: bool,
    ) -> NodeId {
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let named_bindings = if identifier.is_none() || self.parse_optional(SyntaxKind::CommaToken)
        {
            if skip_jsdoc_leading_asterisks {
                self.scanner.set_skip_jsdoc_leading_asterisks(true);
            }
            let named_bindings = if self.token() == SyntaxKind::AsteriskToken {
                self.parse_namespace_import()
            } else {
                self.parse_named_imports_or_exports(true)
            };
            if skip_jsdoc_leading_asterisks {
                self.scanner.set_skip_jsdoc_leading_asterisks(false);
            }
            Some(named_bindings)
        } else {
            None
        };
        self.statement_has_await_identifier = saved_has_await_identifier;
        self.finish_node_data(
            NodeData::ImportClause(ImportClauseData {
                // tsc createImportClause: isTypeOnly is derived, true
                // exactly for the TypeKeyword phase.
                is_type_only: phase_modifier == Some(SyntaxKind::TypeKeyword),
                phase_modifier,
                name: identifier,
                named_bindings,
            }),
            pos,
        )
    }

    /// tsc parseImportEqualsDeclaration.
    fn parse_import_equals_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
        identifier: NodeId,
        is_type_only: bool,
    ) -> NodeId {
        self.parse_expected(SyntaxKind::EqualsToken, None);
        let module_reference = self.parse_module_reference();
        self.parse_semicolon();
        self.finish_node_data(
            NodeData::ImportEqualsDeclaration(ImportEqualsDeclarationData {
                is_type_only,
                modifiers,
                name: Some(identifier),
                module_reference: Some(module_reference),
            }),
            pos,
        )
    }

    fn parse_module_reference(&mut self) -> NodeId {
        if self.is_external_module_reference() {
            self.parse_external_module_reference()
        } else {
            self.parse_entity_name(false, false, None)
        }
    }

    fn parse_external_module_reference(&mut self) -> NodeId {
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::RequireKeyword, None);
        self.parse_expected(SyntaxKind::OpenParenToken, None);
        let expression = self.parse_module_specifier();
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        self.statement_has_await_identifier = saved_has_await_identifier;
        self.finish_node_data(
            NodeData::ExternalModuleReference(ExternalModuleReferenceData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_module_specifier(&mut self) -> NodeId {
        if self.token() == SyntaxKind::StringLiteral {
            self.parse_string_literal()
        } else {
            self.parse_expression()
        }
    }

    fn parse_namespace_import(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::AsteriskToken, None);
        self.parse_expected(SyntaxKind::AsKeyword, None);
        let name = self.parse_identifier_or_missing();
        self.finish_node_data(
            NodeData::NamespaceImport(NamespaceImportData { name: Some(name) }),
            pos,
        )
    }

    fn can_parse_module_export_name(&self) -> bool {
        token_is_identifier_or_keyword(self.token()) || self.token() == SyntaxKind::StringLiteral
    }

    fn parse_module_export_name_plain(&mut self) -> NodeId {
        if self.token() == SyntaxKind::StringLiteral {
            self.parse_string_literal()
        } else {
            self.parse_identifier_name(None)
        }
    }

    fn parse_module_export_name_checked(
        &mut self,
        check_identifier_is_keyword: &mut bool,
        check_identifier_start: &mut usize,
        check_identifier_end: &mut usize,
    ) -> NodeId {
        if self.token() == SyntaxKind::StringLiteral {
            return self.parse_string_literal();
        }
        *check_identifier_is_keyword = is_keyword(self.token()) && !self.is_identifier();
        *check_identifier_start = self.scanner.token_start();
        *check_identifier_end = self.scanner.pos();
        self.parse_identifier_name(None)
    }

    fn parse_named_imports_or_exports(&mut self, is_imports: bool) -> NodeId {
        let pos = self.node_pos();
        let elements = self.parse_bracketed_list(
            ParsingContext::ImportOrExportSpecifiers,
            |parser| Some(parser.parse_import_or_export_specifier(is_imports)),
            SyntaxKind::OpenBraceToken,
            SyntaxKind::CloseBraceToken,
        );
        let data = if is_imports {
            NodeData::NamedImports(NamedImportsData {
                elements: Some(elements),
            })
        } else {
            NodeData::NamedExports(NamedExportsData {
                elements: Some(elements),
            })
        };
        self.finish_node_data(data, pos)
    }

    /// tsc parseImportOrExportSpecifier.
    fn parse_import_or_export_specifier(&mut self, is_import_specifier: bool) -> NodeId {
        let pos = self.node_pos();
        let mut check_identifier_is_keyword = is_keyword(self.token()) && !self.is_identifier();
        let mut check_identifier_start = self.scanner.token_start();
        let mut check_identifier_end = self.scanner.pos();
        let mut is_type_only = false;
        let mut property_name: Option<NodeId> = None;
        let mut can_parse_as_keyword = true;
        let mut name = self.parse_module_export_name_plain();
        if self.arena.node(name).kind == SyntaxKind::Identifier
            && self.identifier_text_is(Some(name), "type")
        {
            if self.token() == SyntaxKind::AsKeyword {
                // `{ type as ... }`: which of type/as is the name depends on
                // what follows the second `as`, if any.
                let first_as = self.parse_identifier_name(None);
                if self.token() == SyntaxKind::AsKeyword {
                    let second_as = self.parse_identifier_name(None);
                    if self.can_parse_module_export_name() {
                        is_type_only = true;
                        property_name = Some(first_as);
                        name = self.parse_module_export_name_checked(
                            &mut check_identifier_is_keyword,
                            &mut check_identifier_start,
                            &mut check_identifier_end,
                        );
                        can_parse_as_keyword = false;
                    } else {
                        property_name = Some(name);
                        name = second_as;
                        can_parse_as_keyword = false;
                    }
                } else if self.can_parse_module_export_name() {
                    property_name = Some(name);
                    can_parse_as_keyword = false;
                    name = self.parse_module_export_name_checked(
                        &mut check_identifier_is_keyword,
                        &mut check_identifier_start,
                        &mut check_identifier_end,
                    );
                } else {
                    is_type_only = true;
                    name = first_as;
                }
            } else if self.can_parse_module_export_name() {
                is_type_only = true;
                name = self.parse_module_export_name_checked(
                    &mut check_identifier_is_keyword,
                    &mut check_identifier_start,
                    &mut check_identifier_end,
                );
            }
        }
        if can_parse_as_keyword && self.token() == SyntaxKind::AsKeyword {
            property_name = Some(name);
            self.parse_expected(SyntaxKind::AsKeyword, None);
            name = self.parse_module_export_name_checked(
                &mut check_identifier_is_keyword,
                &mut check_identifier_start,
                &mut check_identifier_end,
            );
        }
        if is_import_specifier {
            if self.arena.node(name).kind != SyntaxKind::Identifier {
                let name_pos = self.arena.node(name).pos as usize;
                let name_end = self.arena.node(name).end as usize;
                let start = crate::scanner::skip_trivia(self.scanner.text(), name_pos);
                self.parse_error_at_position(
                    start,
                    name_end - start,
                    &gen::Identifier_expected,
                    &[],
                );
                // tsgo parseImportSpecifier: an empty identifier over the
                // name's range (tsc's was a zero-width missing node), so the
                // import still binds and reads as its source text.
                let identifier = self.arena.alloc_missing(SyntaxKind::Identifier, name_pos);
                name = self.finish_node_at(identifier, name_pos, name_end);
            } else if check_identifier_is_keyword {
                self.parse_error_at_position(
                    check_identifier_start,
                    check_identifier_end - check_identifier_start,
                    &gen::Identifier_expected,
                    &[],
                );
            }
        }
        let data = if is_import_specifier {
            NodeData::ImportSpecifier(ImportSpecifierData {
                is_type_only,
                property_name,
                name: Some(name),
            })
        } else {
            NodeData::ExportSpecifier(ExportSpecifierData {
                is_type_only,
                property_name,
                name: Some(name),
            })
        };
        self.finish_node_data(data, pos)
    }

    fn parse_namespace_export(&mut self, pos: usize) -> NodeId {
        let name = self.parse_module_export_name_plain();
        self.finish_node_data(
            NodeData::NamespaceExport(NamespaceExportData { name: Some(name) }),
            pos,
        )
    }

    /// tsc parseExportDeclaration (isTypeOnly has no node-data slot).
    fn parse_export_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let saved_await_context = self.in_await_context();
        let saved_has_await_identifier = self.statement_has_await_identifier;
        self.set_await_context(true);
        let mut export_clause = None;
        let mut module_specifier = None;
        let mut attributes = None;
        let is_type_only = self.parse_optional(SyntaxKind::TypeKeyword);
        let namespace_export_pos = self.node_pos();
        if self.parse_optional(SyntaxKind::AsteriskToken) {
            if self.parse_optional(SyntaxKind::AsKeyword) {
                export_clause = Some(self.parse_namespace_export(namespace_export_pos));
            }
            self.parse_expected(SyntaxKind::FromKeyword, None);
            module_specifier = Some(self.parse_module_specifier());
        } else {
            export_clause = Some(self.parse_named_imports_or_exports(false));
            if self.token() == SyntaxKind::FromKeyword
                || self.token() == SyntaxKind::StringLiteral
                    && !self.scanner.has_preceding_line_break()
            {
                self.parse_expected(SyntaxKind::FromKeyword, None);
                module_specifier = Some(self.parse_module_specifier());
            }
        }
        if module_specifier.is_some()
            && matches!(
                self.token(),
                SyntaxKind::WithKeyword | SyntaxKind::AssertKeyword
            )
            && !self.scanner.has_preceding_line_break()
        {
            attributes = Some(self.parse_import_attributes(self.token(), false));
        }
        self.parse_semicolon();
        self.set_await_context(saved_await_context);
        self.statement_has_await_identifier = saved_has_await_identifier;
        self.finish_node_data(
            NodeData::ExportDeclaration(ExportDeclarationData {
                is_type_only,
                modifiers,
                export_clause,
                module_specifier,
                attributes,
            }),
            pos,
        )
    }

    /// tsc parseExportAssignment.
    fn parse_export_assignment(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let saved_await_context = self.in_await_context();
        let saved_has_await_identifier = self.statement_has_await_identifier;
        self.set_await_context(true);
        let is_export_equals = if self.parse_optional(SyntaxKind::EqualsToken) {
            Some(true)
        } else {
            self.parse_expected(SyntaxKind::DefaultKeyword, None);
            None
        };
        let expression = self.parse_assignment_expression_or_higher(true);
        self.parse_semicolon();
        self.set_await_context(saved_await_context);
        self.statement_has_await_identifier = saved_has_await_identifier;
        self.finish_node_data(
            NodeData::ExportAssignment(ExportAssignmentData {
                is_export_equals,
                modifiers,
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn try_parse_import_attributes(&mut self) -> Option<NodeId> {
        if self.token() == SyntaxKind::WithKeyword
            || self.token() == SyntaxKind::AssertKeyword && !self.scanner.has_preceding_line_break()
        {
            Some(self.parse_import_attributes(self.token(), false))
        } else {
            None
        }
    }

    fn parse_empty_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::SemicolonToken, None);
        self.finish_node_data(NodeData::EmptyStatement(EmptyStatementData {}), pos)
    }

    fn parse_block(
        &mut self,
        ignore_missing_open_brace: bool,
        diagnostic_message: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        let pos = self.node_pos();
        let open_brace_position = self.scanner.token_start();
        let open_brace_parsed = self.parse_expected(SyntaxKind::OpenBraceToken, diagnostic_message);
        let (statements, multi_line) = if open_brace_parsed || ignore_missing_open_brace {
            let multi_line = self.scanner.has_preceding_line_break();
            let statements = self.parse_list(ParsingContext::BlockStatements, |parser| {
                Some(parser.parse_statement())
            });
            self.parse_expected_matching_brackets(
                SyntaxKind::OpenBraceToken,
                SyntaxKind::CloseBraceToken,
                open_brace_parsed,
                open_brace_position,
            );
            (statements, Some(multi_line))
        } else {
            (self.arena.empty_array(self.node_pos()), None)
        };

        let block = self.finish_node_data(
            NodeData::Block(BlockData {
                statements: Some(statements),
            }),
            pos,
        );
        self.arena
            .node_mut_preserving_kind(block)
            .set_multi_line(multi_line);

        if self.token() == SyntaxKind::EqualsToken {
            self.parse_error_at_current_token(
                &gen::Declaration_or_statement_expected_This_follows_a_block_of_statements_so_if_you_intended_to_write_a_destructuring_assignment_you_might_need_to_wrap_the_whole_assignment_in_parentheses,
                &[],
            );
            self.record_token_skip(ParseTokenSkipSite::BlockTrailingEquals);
            self.next_token();
        }

        block
    }

    fn parse_if_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::IfKeyword, None);
        let open_paren_position = self.scanner.token_start();
        let open_paren_parsed = self.parse_expected(SyntaxKind::OpenParenToken, None);
        let expression = self.allow_in(|parser| parser.parse_expression());
        self.parse_expected_matching_brackets(
            SyntaxKind::OpenParenToken,
            SyntaxKind::CloseParenToken,
            open_paren_parsed,
            open_paren_position,
        );
        let then_statement = self.parse_statement();
        let else_statement = if self.parse_optional(SyntaxKind::ElseKeyword) {
            Some(self.parse_statement())
        } else {
            None
        };
        self.finish_node_data(
            NodeData::IfStatement(IfStatementData {
                expression: Some(expression),
                then_statement: Some(then_statement),
                else_statement,
            }),
            pos,
        )
    }

    fn parse_do_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::DoKeyword, None);
        let statement = self.parse_statement();
        self.parse_expected(SyntaxKind::WhileKeyword, None);
        let open_paren_position = self.scanner.token_start();
        let open_paren_parsed = self.parse_expected(SyntaxKind::OpenParenToken, None);
        let expression = self.allow_in(|parser| parser.parse_expression());
        self.parse_expected_matching_brackets(
            SyntaxKind::OpenParenToken,
            SyntaxKind::CloseParenToken,
            open_paren_parsed,
            open_paren_position,
        );
        self.parse_optional(SyntaxKind::SemicolonToken);
        self.finish_node_data(
            NodeData::DoStatement(DoStatementData {
                statement: Some(statement),
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_while_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::WhileKeyword, None);
        let open_paren_position = self.scanner.token_start();
        let open_paren_parsed = self.parse_expected(SyntaxKind::OpenParenToken, None);
        let expression = self.allow_in(|parser| parser.parse_expression());
        self.parse_expected_matching_brackets(
            SyntaxKind::OpenParenToken,
            SyntaxKind::CloseParenToken,
            open_paren_parsed,
            open_paren_position,
        );
        let statement = self.parse_statement();
        self.finish_node_data(
            NodeData::WhileStatement(WhileStatementData {
                expression: Some(expression),
                statement: Some(statement),
            }),
            pos,
        )
    }

    fn parse_for_or_for_in_or_for_of_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::ForKeyword, None);
        let await_modifier = self.parse_optional_token(SyntaxKind::AwaitKeyword);
        self.parse_expected(SyntaxKind::OpenParenToken, None);

        let initializer = if self.token() == SyntaxKind::SemicolonToken {
            None
        } else if self.is_variable_statement_start() {
            Some(self.parse_variable_declaration_list(true))
        } else {
            Some(self.disallow_in(|parser| parser.parse_expression()))
        };

        // 33177: `awaitToken ? parseExpected(of) : parseOptional(of)`
        // — a FAILED parseExpected (false) falls through to the
        // for-in/plain-for arms, so `for await (x in y)` recovers as a
        // ForInStatement (with the 1005 parse error), never a
        // ForOfStatement over a fabricated expression.
        let is_for_of = if await_modifier.is_some() {
            self.parse_expected(SyntaxKind::OfKeyword, None)
        } else {
            self.parse_optional(SyntaxKind::OfKeyword)
        };

        if is_for_of {
            let expression =
                self.allow_in(|parser| parser.parse_assignment_expression_or_higher(true));
            self.parse_expected(SyntaxKind::CloseParenToken, None);
            let statement = self.parse_statement();
            return self.finish_node_data(
                NodeData::ForOfStatement(ForOfStatementData {
                    await_modifier,
                    initializer,
                    expression: Some(expression),
                    statement: Some(statement),
                }),
                pos,
            );
        }

        if self.parse_optional(SyntaxKind::InKeyword) {
            let expression = self.allow_in(|parser| parser.parse_expression());
            self.parse_expected(SyntaxKind::CloseParenToken, None);
            let statement = self.parse_statement();
            return self.finish_node_data(
                NodeData::ForInStatement(ForInStatementData {
                    initializer,
                    expression: Some(expression),
                    statement: Some(statement),
                }),
                pos,
            );
        }

        self.parse_expected(SyntaxKind::SemicolonToken, None);
        let condition = if !matches!(
            self.token(),
            SyntaxKind::SemicolonToken | SyntaxKind::CloseParenToken
        ) {
            Some(self.allow_in(|parser| parser.parse_expression()))
        } else {
            None
        };
        self.parse_expected(SyntaxKind::SemicolonToken, None);
        let incrementor = if self.token() != SyntaxKind::CloseParenToken {
            Some(self.allow_in(|parser| parser.parse_expression()))
        } else {
            None
        };
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        let statement = self.parse_statement();
        self.finish_node_data(
            NodeData::ForStatement(ForStatementData {
                initializer,
                condition,
                incrementor,
                statement: Some(statement),
            }),
            pos,
        )
    }

    fn parse_break_or_continue_statement(&mut self, is_break: bool) -> NodeId {
        let pos = self.node_pos();
        let keyword = if is_break {
            SyntaxKind::BreakKeyword
        } else {
            SyntaxKind::ContinueKeyword
        };
        self.parse_expected(keyword, None);
        let label = if self.can_parse_semicolon() {
            None
        } else {
            // tsc parseIdentifier: reserved words (await in await context)
            // become missing identifiers with 1003.
            Some(self.parse_identifier_or_missing())
        };
        self.parse_semicolon();

        if is_break {
            self.finish_node_data(NodeData::BreakStatement(BreakStatementData { label }), pos)
        } else {
            self.finish_node_data(
                NodeData::ContinueStatement(ContinueStatementData { label }),
                pos,
            )
        }
    }

    fn parse_return_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::ReturnKeyword, None);
        let expression = if self.can_parse_semicolon() {
            None
        } else {
            Some(self.allow_in(|parser| parser.parse_expression()))
        };
        self.parse_semicolon();
        self.finish_node_data(
            NodeData::ReturnStatement(ReturnStatementData { expression }),
            pos,
        )
    }

    fn parse_with_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::WithKeyword, None);
        let open_paren_position = self.scanner.token_start();
        let open_paren_parsed = self.parse_expected(SyntaxKind::OpenParenToken, None);
        let expression = self.allow_in(|parser| parser.parse_expression());
        self.parse_expected_matching_brackets(
            SyntaxKind::OpenParenToken,
            SyntaxKind::CloseParenToken,
            open_paren_parsed,
            open_paren_position,
        );
        let statement =
            self.do_in_context(NodeFlags::IN_WITH_STATEMENT, NodeFlags::NONE, |parser| {
                parser.parse_statement()
            });
        self.finish_node_data(
            NodeData::WithStatement(WithStatementData {
                expression: Some(expression),
                statement: Some(statement),
            }),
            pos,
        )
    }

    fn parse_switch_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::SwitchKeyword, None);
        self.parse_expected(SyntaxKind::OpenParenToken, None);
        let expression = self.allow_in(|parser| parser.parse_expression());
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        let case_block = self.parse_case_block();
        self.finish_node_data(
            NodeData::SwitchStatement(SwitchStatementData {
                expression: Some(expression),
                case_block: Some(case_block),
            }),
            pos,
        )
    }

    fn parse_case_block(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenBraceToken, None);
        let clauses = self.parse_list(ParsingContext::SwitchClauses, |parser| {
            Some(parser.parse_case_or_default_clause())
        });
        self.parse_expected(SyntaxKind::CloseBraceToken, None);
        self.finish_node_data(
            NodeData::CaseBlock(CaseBlockData {
                clauses: Some(clauses),
            }),
            pos,
        )
    }

    fn parse_case_or_default_clause(&mut self) -> NodeId {
        if self.token() == SyntaxKind::CaseKeyword {
            self.parse_case_clause()
        } else {
            self.parse_default_clause()
        }
    }

    fn parse_case_clause(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::CaseKeyword, None);
        let expression = self.allow_in(|parser| parser.parse_expression());
        self.parse_expected(SyntaxKind::ColonToken, None);
        let statements = self.parse_list(ParsingContext::SwitchClauseStatements, |parser| {
            Some(parser.parse_statement())
        });
        self.finish_node_data(
            NodeData::CaseClause(CaseClauseData {
                expression: Some(expression),
                statements: Some(statements),
            }),
            pos,
        )
    }

    fn parse_default_clause(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::DefaultKeyword, None);
        self.parse_expected(SyntaxKind::ColonToken, None);
        let statements = self.parse_list(ParsingContext::SwitchClauseStatements, |parser| {
            Some(parser.parse_statement())
        });
        self.finish_node_data(
            NodeData::DefaultClause(DefaultClauseData {
                statements: Some(statements),
            }),
            pos,
        )
    }

    fn parse_throw_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::ThrowKeyword, None);
        let expression = if self.scanner.has_preceding_line_break() {
            // tsc: an ASI'd throw gets an EMPTY identifier without a parse
            // error here; the missing-semicolon path reports instead.
            let pos = self.node_pos();
            let id = self.arena.alloc_node(
                NodeData::Identifier(IdentifierData {
                    escaped_text: tsc_types::EscapedName::from_identifier_escaped_text(""),
                }),
                pos,
                pos,
                NodeFlags::NONE,
            );
            self.finish_node(id, pos)
        } else {
            self.allow_in(|parser| parser.parse_expression())
        };
        self.parse_semicolon();
        self.finish_node_data(
            NodeData::ThrowStatement(ThrowStatementData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_try_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::TryKeyword, None);
        let try_block = self.parse_block(false, None);
        let catch_clause = if self.token() == SyntaxKind::CatchKeyword {
            Some(self.parse_catch_clause())
        } else {
            None
        };
        let finally_block = if catch_clause.is_none() || self.token() == SyntaxKind::FinallyKeyword
        {
            self.parse_expected(
                SyntaxKind::FinallyKeyword,
                Some(&gen::catch_or_finally_expected),
            );
            Some(self.parse_block(false, None))
        } else {
            None
        };
        self.finish_node_data(
            NodeData::TryStatement(TryStatementData {
                try_block: Some(try_block),
                catch_clause,
                finally_block,
            }),
            pos,
        )
    }

    fn parse_catch_clause(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::CatchKeyword, None);
        let variable_declaration = if self.parse_optional(SyntaxKind::OpenParenToken) {
            let declaration = self.parse_variable_declaration(false);
            self.parse_expected(SyntaxKind::CloseParenToken, None);
            Some(declaration)
        } else {
            None
        };
        let block = self.parse_block(false, None);
        self.finish_node_data(
            NodeData::CatchClause(CatchClauseData {
                variable_declaration,
                block: Some(block),
            }),
            pos,
        )
    }

    fn parse_debugger_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::DebuggerKeyword, None);
        self.parse_semicolon();
        self.finish_node_data(NodeData::DebuggerStatement(DebuggerStatementData {}), pos)
    }

    fn parse_expression_or_labeled_statement(&mut self) -> NodeId {
        let pos = self.node_pos();
        let expression = self.allow_in(|parser| parser.parse_expression());
        if self.is_identifier_node(expression) && self.parse_optional(SyntaxKind::ColonToken) {
            let statement = self.parse_statement();
            return self.finish_node_data(
                NodeData::LabeledStatement(LabeledStatementData {
                    label: Some(expression),
                    statement: Some(statement),
                }),
                pos,
            );
        }
        if !self.try_parse_semicolon() {
            self.parse_error_for_missing_semicolon_after(expression);
        }
        self.finish_node_data(
            NodeData::ExpressionStatement(ExpressionStatementData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_variable_statement(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let declaration_list = self.parse_variable_declaration_list(false);
        self.parse_semicolon();
        if self.may_bind_export_twins(modifiers) {
            let names = match self.arena.node(declaration_list).data() {
                NodeData::VariableDeclarationList(data) => data.declarations.map_or(0, |list| {
                    self.arena
                        .node_array(list)
                        .nodes
                        .iter()
                        .map(|&declaration| match self.arena.node(declaration).data() {
                            NodeData::VariableDeclaration(data) => {
                                data.name.map_or(0, |name| self.declared_names(name))
                            }
                            _ => 0,
                        })
                        .sum()
                }),
                _ => 0,
            };
            self.arena.add_symbol_bound(names);
        }
        self.finish_node_data(
            NodeData::VariableStatement(VariableStatementData {
                modifiers,
                declaration_list: Some(declaration_list),
            }),
            pos,
        )
    }

    fn parse_variable_declaration_list(&mut self, in_for_statement_initializer: bool) -> NodeId {
        let pos = self.node_pos();
        let mut flags = NodeFlags::NONE;
        match self.token() {
            SyntaxKind::VarKeyword => {}
            SyntaxKind::LetKeyword => flags |= NodeFlags::LET,
            SyntaxKind::ConstKeyword => flags |= NodeFlags::CONST,
            SyntaxKind::UsingKeyword => flags |= NodeFlags::USING,
            SyntaxKind::AwaitKeyword if self.is_await_using_declaration() => {
                flags |= NodeFlags::AWAIT_USING;
                self.next_token();
            }
            _ => {}
        }
        self.next_token();

        let declarations = if self.token() == SyntaxKind::OfKeyword
            && self.look_ahead(|parser| {
                parser.next_token();
                parser.is_identifier() && parser.next_token() == SyntaxKind::CloseParenToken
            }) {
            self.arena.empty_array(self.node_pos())
        } else if in_for_statement_initializer {
            self.disallow_in(|parser| {
                parser.parse_delimited_list(
                    ParsingContext::VariableDeclarations,
                    |parser| Some(parser.parse_variable_declaration(false)),
                    false,
                )
            })
        } else {
            self.parse_delimited_list(
                ParsingContext::VariableDeclarations,
                |parser| Some(parser.parse_variable_declaration(true)),
                false,
            )
        };

        self.finish_node_with_flags(
            NodeData::VariableDeclarationList(VariableDeclarationListData {
                declarations: Some(declarations),
            }),
            pos,
            flags,
        )
    }

    fn parse_variable_declaration(&mut self, allow_exclamation: bool) -> NodeId {
        let pos = self.node_pos();
        let name = self.parse_identifier_or_pattern(Some(
            &gen::Private_identifiers_are_not_allowed_in_variable_declarations,
        ));
        let exclamation_token = if allow_exclamation
            && self.arena.node(name).kind == SyntaxKind::Identifier
            && self.token() == SyntaxKind::ExclamationToken
            && !self.scanner.has_preceding_line_break()
        {
            Some(self.parse_token_node())
        } else {
            None
        };
        let r#type = self.parse_type_annotation();
        let initializer = if matches!(self.token(), SyntaxKind::InKeyword | SyntaxKind::OfKeyword) {
            None
        } else {
            self.parse_initializer()
        };
        self.finish_node_data(
            NodeData::VariableDeclaration(VariableDeclarationData {
                name: Some(name),
                exclamation_token,
                r#type,
                initializer,
            }),
            pos,
        )
    }

    fn parse_identifier_or_pattern(
        &mut self,
        private_identifier_diagnostic_message: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        match self.token() {
            SyntaxKind::OpenBracketToken => self.parse_array_binding_pattern(),
            SyntaxKind::OpenBraceToken => self.parse_object_binding_pattern(),
            _ => self.parse_binding_identifier_with_message(private_identifier_diagnostic_message),
        }
    }

    fn parse_array_binding_pattern(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenBracketToken, None);
        let elements = self.allow_in(|parser| {
            parser.parse_delimited_list(
                ParsingContext::ArrayBindingElements,
                |parser| Some(parser.parse_array_binding_element()),
                false,
            )
        });
        self.parse_expected(SyntaxKind::CloseBracketToken, None);
        self.finish_node_data(
            NodeData::ArrayBindingPattern(ArrayBindingPatternData {
                elements: Some(elements),
            }),
            pos,
        )
    }

    /// tsc parseArrayBindingElement.
    fn parse_array_binding_element(&mut self) -> NodeId {
        let pos = self.node_pos();
        if self.token() == SyntaxKind::CommaToken {
            return self
                .finish_node_data(NodeData::OmittedExpression(OmittedExpressionData {}), pos);
        }
        let dot_dot_dot_token = self.parse_optional_token(SyntaxKind::DotDotDotToken);
        let name = self.parse_identifier_or_pattern(None);
        let initializer = self.parse_initializer();
        self.finish_node_data(
            NodeData::BindingElement(BindingElementData {
                dot_dot_dot_token,
                property_name: None,
                name: Some(name),
                initializer,
            }),
            pos,
        )
    }

    fn parse_object_binding_pattern(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenBraceToken, None);
        let elements = self.allow_in(|parser| {
            parser.parse_delimited_list(
                ParsingContext::ObjectBindingElements,
                |parser| Some(parser.parse_object_binding_element()),
                false,
            )
        });
        self.parse_expected(SyntaxKind::CloseBraceToken, None);
        self.finish_node_data(
            NodeData::ObjectBindingPattern(ObjectBindingPatternData {
                elements: Some(elements),
            }),
            pos,
        )
    }

    /// tsc parseObjectBindingElement.
    fn parse_object_binding_element(&mut self) -> NodeId {
        let pos = self.node_pos();
        let dot_dot_dot_token = self.parse_optional_token(SyntaxKind::DotDotDotToken);
        let token_is_identifier = self.is_binding_identifier();
        let mut property_name = Some(self.parse_property_name());
        let name = if token_is_identifier && self.token() != SyntaxKind::ColonToken {
            property_name.take().expect("property name was just parsed")
        } else {
            self.parse_expected(SyntaxKind::ColonToken, None);
            self.parse_identifier_or_pattern(None)
        };
        let initializer = self.parse_initializer();
        self.finish_node_data(
            NodeData::BindingElement(BindingElementData {
                dot_dot_dot_token,
                property_name,
                name: Some(name),
                initializer,
            }),
            pos,
        )
    }

    /// tsc parseBindingIdentifier.
    fn parse_binding_identifier(&mut self) -> NodeId {
        self.parse_binding_identifier_with_message(None)
    }

    fn parse_binding_identifier_with_message(
        &mut self,
        private_identifier_diagnostic_message: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        let is_binding_identifier = self.is_binding_identifier();
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let id = self.create_identifier_node(
            is_binding_identifier,
            None,
            private_identifier_diagnostic_message,
        );
        self.statement_has_await_identifier = saved_has_await_identifier;
        id
    }

    fn parse_identifier(&mut self) -> NodeId {
        let pos = if self.scanner.has_preceding_jsdoc_leading_asterisks() {
            self.scanner.token_start()
        } else {
            self.node_pos()
        };
        let end = self.scanner.pos();
        // tsgo newIdentifier: an `await` identifier marks the statement. The
        // scanner gives `await` (escaped or not) the AwaitKeyword kind.
        if self.token() == SyntaxKind::AwaitKeyword {
            self.statement_has_await_identifier = true;
        }
        let escaped_text = self.current_token_name();
        // tsc factory createIdentifier (21609): escapedText is the
        // ESCAPED form; `text` (idText) stays raw.
        self.next_token_without_check();
        self.alloc_and_finish(
            NodeData::Identifier(IdentifierData { escaped_text }),
            pos,
            end,
            NodeFlags::NONE,
        )
    }

    fn parse_private_identifier(&mut self) -> NodeId {
        let pos = self.node_pos();
        let end = self.scanner.pos();
        let escaped_text = self.current_token_name();
        // tsc factory createPrivateIdentifier: escapedText is escaped.
        self.next_token_without_check();
        self.alloc_and_finish(
            NodeData::PrivateIdentifier(PrivateIdentifierData { escaped_text }),
            pos,
            end,
            NodeFlags::NONE,
        )
    }

    fn parse_expression(&mut self) -> NodeId {
        let save_decorator_context = self.in_decorator_context();
        if save_decorator_context {
            self.set_decorator_context(false);
        }
        let pos = self.node_pos();
        let mut expr = self.parse_assignment_expression_or_higher(true);
        while let Some(operator_token) = self.parse_optional_token(SyntaxKind::CommaToken) {
            let right = self.parse_assignment_expression_or_higher(true);
            expr = self.make_binary_expression(expr, operator_token, right, pos);
        }
        if save_decorator_context {
            self.set_decorator_context(true);
        }
        expr
    }

    fn parse_assignment_expression_or_higher(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> NodeId {
        if self.is_yield_expression() {
            return self.parse_yield_expression();
        }
        let arrow_expression = self
            .try_parse_parenthesized_arrow_function_expression(allow_return_type_in_arrow_function)
            .or_else(|| {
                self.try_parse_async_simple_arrow_function_expression(
                    allow_return_type_in_arrow_function,
                )
            });
        if let Some(arrow_expression) = arrow_expression {
            return arrow_expression;
        }
        let pos = self.node_pos();
        let expr = self.parse_binary_expression_or_higher(LOWEST_OPERATOR_PRECEDENCE);
        if self.arena.node(expr).kind == SyntaxKind::Identifier
            && self.token() == SyntaxKind::EqualsGreaterThanToken
        {
            return self.parse_simple_arrow_function_expression(
                pos,
                expr,
                allow_return_type_in_arrow_function,
                None,
            );
        }
        if is_left_hand_side_expression_kind(self.arena.node(expr).kind)
            && is_assignment_operator(self.scanner.re_scan_greater_token())
        {
            // `f.a = …` may declare an expando member of `f` (a JavaScript
            // file counts every assignment already).
            if self.token() == SyntaxKind::EqualsToken
                && !self.javascript_file
                && self.is_entity_member_access(expr)
            {
                self.arena.add_symbol_bound(1);
            }
            let operator_token = self.parse_token_node();
            let right =
                self.parse_assignment_expression_or_higher(allow_return_type_in_arrow_function);
            return self.make_binary_expression(expr, operator_token, right, pos);
        }
        self.parse_conditional_expression_rest(expr, pos, allow_return_type_in_arrow_function)
    }

    fn parse_conditional_expression_rest(
        &mut self,
        left_operand: NodeId,
        pos: usize,
        allow_return_type_in_arrow_function: bool,
    ) -> NodeId {
        let Some(question_token) = self.parse_optional_token(SyntaxKind::QuestionToken) else {
            return left_operand;
        };
        let when_true = self.do_in_context(
            NodeFlags::NONE,
            NodeFlags::DISALLOW_IN_CONTEXT | NodeFlags::DECORATOR_CONTEXT,
            |parser| parser.parse_assignment_expression_or_higher(false),
        );
        let colon_token = self.parse_expected_token(SyntaxKind::ColonToken, None);
        let when_false = if self.node_is_present(colon_token) {
            self.parse_assignment_expression_or_higher(allow_return_type_in_arrow_function)
        } else {
            self.create_missing_node(
                SyntaxKind::Identifier,
                false,
                Some(&gen::_0_expected),
                &[&token_to_string(SyntaxKind::ColonToken)],
            )
        };
        self.finish_node_data(
            NodeData::ConditionalExpression(ConditionalExpressionData {
                condition: Some(left_operand),
                question_token: Some(question_token),
                when_true: Some(when_true),
                colon_token: Some(colon_token),
                when_false: Some(when_false),
            }),
            pos,
        )
    }

    fn try_parse_parenthesized_arrow_function_expression(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<NodeId> {
        match self.is_parenthesized_arrow_function_expression() {
            Tristate::False => None,
            Tristate::True => self.parse_parenthesized_arrow_function_expression(true, true),
            Tristate::Unknown => self.try_parse(|parser| {
                parser.parse_possible_parenthesized_arrow_function_expression(
                    allow_return_type_in_arrow_function,
                )
            }),
        }
    }

    fn is_parenthesized_arrow_function_expression(&mut self) -> Tristate {
        if matches!(
            self.token(),
            SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken | SyntaxKind::AsyncKeyword
        ) {
            return self
                .look_ahead(|parser| parser.is_parenthesized_arrow_function_expression_worker());
        }
        if self.token() == SyntaxKind::EqualsGreaterThanToken {
            // ERROR RECOVERY TWEAK: "a, => b" — treat => as a (bad) arrow.
            return Tristate::True;
        }
        Tristate::False
    }

    fn is_parenthesized_arrow_function_expression_worker(&mut self) -> Tristate {
        if self.token() == SyntaxKind::AsyncKeyword {
            self.next_token();
            if self.scanner.has_preceding_line_break() {
                return Tristate::False;
            }
            if !matches!(
                self.token(),
                SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
            ) {
                return Tristate::False;
            }
        }

        let first = self.token();
        let second = self.next_token();

        if first == SyntaxKind::OpenParenToken {
            if second == SyntaxKind::CloseParenToken {
                let third = self.next_token();
                return match third {
                    SyntaxKind::EqualsGreaterThanToken
                    | SyntaxKind::ColonToken
                    | SyntaxKind::OpenBraceToken => Tristate::True,
                    _ => Tristate::False,
                };
            }
            if matches!(
                second,
                SyntaxKind::OpenBracketToken | SyntaxKind::OpenBraceToken
            ) {
                return Tristate::Unknown;
            }
            if second == SyntaxKind::DotDotDotToken {
                return Tristate::True;
            }
            if self.is_modifier_kind(second)
                && second != SyntaxKind::AsyncKeyword
                && self.look_ahead(|parser| {
                    parser.next_token();
                    parser.is_identifier()
                })
            {
                if self.next_token() == SyntaxKind::AsKeyword {
                    return Tristate::False;
                }
                return Tristate::True;
            }
            if !self.is_identifier() && second != SyntaxKind::ThisKeyword {
                return Tristate::False;
            }
            match self.next_token() {
                SyntaxKind::ColonToken => Tristate::True,
                SyntaxKind::QuestionToken => {
                    self.next_token();
                    if matches!(
                        self.token(),
                        SyntaxKind::ColonToken
                            | SyntaxKind::CommaToken
                            | SyntaxKind::EqualsToken
                            | SyntaxKind::CloseParenToken
                    ) {
                        return Tristate::True;
                    }
                    Tristate::False
                }
                SyntaxKind::CommaToken | SyntaxKind::EqualsToken | SyntaxKind::CloseParenToken => {
                    Tristate::Unknown
                }
                _ => Tristate::False,
            }
        } else {
            debug_assert_eq!(first, SyntaxKind::LessThanToken);
            if !self.is_identifier() && self.token() != SyntaxKind::ConstKeyword {
                return Tristate::False;
            }
            if self.language_variant == LanguageVariant::Jsx {
                let is_arrow_function_in_jsx = self.look_ahead(|parser| {
                    parser.parse_optional(SyntaxKind::ConstKeyword);
                    let third = parser.next_token();
                    if third == SyntaxKind::ExtendsKeyword {
                        let fourth = parser.next_token();
                        !matches!(
                            fourth,
                            SyntaxKind::EqualsToken
                                | SyntaxKind::GreaterThanToken
                                | SyntaxKind::SlashToken
                        )
                    } else {
                        matches!(third, SyntaxKind::CommaToken | SyntaxKind::EqualsToken)
                    }
                });
                if is_arrow_function_in_jsx {
                    return Tristate::True;
                }
                return Tristate::False;
            }
            Tristate::Unknown
        }
    }

    fn parse_possible_parenthesized_arrow_function_expression(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<NodeId> {
        let token_pos = self.scanner.token_start();
        if self.not_parenthesized_arrow.contains(&token_pos) {
            return None;
        }
        let result = self.parse_parenthesized_arrow_function_expression(
            false,
            allow_return_type_in_arrow_function,
        );
        if result.is_none() {
            self.not_parenthesized_arrow.insert(token_pos);
        }
        result
    }

    fn try_parse_async_simple_arrow_function_expression(
        &mut self,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<NodeId> {
        if self.token() == SyntaxKind::AsyncKeyword
            && self.look_ahead(|parser| parser.next_is_un_parenthesized_async_arrow_function())
        {
            let pos = self.node_pos();
            let async_modifier = self.parse_modifiers_for_arrow_function();
            let expr = self.parse_binary_expression_or_higher(LOWEST_OPERATOR_PRECEDENCE);
            return Some(self.parse_simple_arrow_function_expression(
                pos,
                expr,
                allow_return_type_in_arrow_function,
                async_modifier,
            ));
        }
        None
    }

    /// tsgo nextIsUnParenthesizedAsyncArrowFunction (parser.go:4594): `async`
    /// and an identifier on one line, then `=>` on the same line. It reads
    /// tokens only; the 6.0.3 lookahead parsed a whole binary expression
    /// after `async`, so the body of every `async function` expression was
    /// parsed twice.
    fn next_is_un_parenthesized_async_arrow_function(&mut self) -> bool {
        if self.token() != SyntaxKind::AsyncKeyword {
            return false;
        }
        self.next_token();
        // `async =>` is a simple arrow function whose parameter is `async`,
        // which parse_assignment_expression_or_higher parses.
        if self.scanner.has_preceding_line_break()
            || self.token() == SyntaxKind::EqualsGreaterThanToken
            || !self.is_identifier()
        {
            return false;
        }
        self.next_token_without_check();
        !self.scanner.has_preceding_line_break()
            && self.token() == SyntaxKind::EqualsGreaterThanToken
    }

    /// tsc parseContextualModifier.
    fn parse_contextual_modifier(&mut self, t: SyntaxKind) -> bool {
        self.token() == t && self.try_parse(|parser| parser.next_token_can_follow_modifier())
    }

    fn next_token_is_on_same_line_and_can_follow_modifier(&mut self) -> bool {
        self.next_token();
        if self.scanner.has_preceding_line_break() {
            return false;
        }
        self.can_follow_modifier()
    }

    fn next_token_can_follow_modifier(&mut self) -> bool {
        match self.token() {
            SyntaxKind::ConstKeyword => self.next_token() == SyntaxKind::EnumKeyword,
            SyntaxKind::ExportKeyword => {
                self.next_token();
                if self.token() == SyntaxKind::DefaultKeyword {
                    return self
                        .look_ahead(|parser| parser.next_token_can_follow_default_keyword());
                }
                if self.token() == SyntaxKind::TypeKeyword {
                    return self
                        .look_ahead(|parser| parser.next_token_can_follow_export_modifier());
                }
                self.can_follow_export_modifier()
            }
            SyntaxKind::DefaultKeyword => self.next_token_can_follow_default_keyword(),
            SyntaxKind::StaticKeyword => {
                self.next_token();
                self.can_follow_modifier()
            }
            SyntaxKind::GetKeyword | SyntaxKind::SetKeyword => {
                self.next_token();
                self.can_follow_get_or_set_keyword()
            }
            _ => self.next_token_is_on_same_line_and_can_follow_modifier(),
        }
    }

    fn can_follow_export_modifier(&self) -> bool {
        self.token() == SyntaxKind::AtToken
            || self.token() != SyntaxKind::AsteriskToken
                && self.token() != SyntaxKind::AsKeyword
                && self.token() != SyntaxKind::OpenBraceToken
                && self.can_follow_modifier()
    }

    fn next_token_can_follow_export_modifier(&mut self) -> bool {
        self.next_token();
        self.can_follow_export_modifier()
    }

    fn parse_any_contextual_modifier(&mut self) -> bool {
        self.is_modifier_kind(self.token())
            && self.try_parse(|parser| parser.next_token_can_follow_modifier())
    }

    fn can_follow_modifier(&self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::OpenBracketToken
                | SyntaxKind::OpenBraceToken
                | SyntaxKind::AsteriskToken
                | SyntaxKind::DotDotDotToken
        ) || self.is_literal_property_name()
    }

    fn can_follow_get_or_set_keyword(&self) -> bool {
        self.token() == SyntaxKind::OpenBracketToken || self.is_literal_property_name()
    }

    fn next_token_can_follow_default_keyword(&mut self) -> bool {
        self.next_token();
        match self.token() {
            SyntaxKind::ClassKeyword
            | SyntaxKind::FunctionKeyword
            | SyntaxKind::InterfaceKeyword
            | SyntaxKind::AtToken => true,
            SyntaxKind::AbstractKeyword => {
                self.look_ahead(|parser| parser.next_token_is_class_keyword_on_same_line())
            }
            SyntaxKind::AsyncKeyword => {
                self.look_ahead(|parser| parser.next_token_is_function_keyword_on_same_line())
            }
            _ => false,
        }
    }

    fn next_token_is_class_keyword_on_same_line(&mut self) -> bool {
        self.next_token();
        self.token() == SyntaxKind::ClassKeyword && !self.scanner.has_preceding_line_break()
    }

    fn next_token_is_function_keyword_on_same_line(&mut self) -> bool {
        self.next_token();
        self.token() == SyntaxKind::FunctionKeyword && !self.scanner.has_preceding_line_break()
    }

    fn next_token_is_open_brace(&mut self) -> bool {
        self.next_token() == SyntaxKind::OpenBraceToken
    }

    /// tsc parseDecoratorExpression.
    fn parse_decorator_expression(&mut self) -> NodeId {
        if self.in_await_context() && self.token() == SyntaxKind::AwaitKeyword {
            // `@await x` inside an async body: `await` cannot be an
            // identifier here, so a missing identifier heads the chain.
            let pos = self.node_pos();
            let is_identifier = self.is_identifier();
            let await_expression =
                self.create_identifier_node(is_identifier, Some(&gen::Expression_expected), None);
            // This branch consumes the invalid await token after producing
            // an empty chain head. Retain its typed recovery provenance.
            self.record_token_skip(ParseTokenSkipSite::DecoratorAwait);
            self.next_token();
            let member_expression = self.parse_member_expression_rest(pos, await_expression, true);
            return self.parse_call_expression_rest(pos, member_expression);
        }
        self.parse_left_hand_side_expression_or_higher()
    }

    fn try_parse_decorator(&mut self) -> Option<NodeId> {
        let pos = self.node_pos();
        if !self.parse_optional(SyntaxKind::AtToken) {
            return None;
        }
        let expression =
            self.do_in_context(NodeFlags::DECORATOR_CONTEXT, NodeFlags::NONE, |parser| {
                parser.parse_decorator_expression()
            });
        Some(self.finish_node_data(
            NodeData::Decorator(DecoratorData {
                expression: Some(expression),
            }),
            pos,
        ))
    }

    /// tsc tryParseModifier.
    fn try_parse_modifier(
        &mut self,
        has_seen_static_modifier: bool,
        permit_const_as_modifier: bool,
        stop_on_start_of_class_static_block: bool,
    ) -> Option<NodeId> {
        let pos = self.node_pos();
        let kind = self.token();
        if self.token() == SyntaxKind::ConstKeyword && permit_const_as_modifier {
            if !self.try_parse(|parser| parser.next_token_is_on_same_line_and_can_follow_modifier())
            {
                return None;
            }
        } else {
            if self.token() == SyntaxKind::StaticKeyword
                && (has_seen_static_modifier
                    || stop_on_start_of_class_static_block
                        && self.look_ahead(|parser| parser.next_token_is_open_brace()))
            {
                return None;
            }
            if !self.parse_any_contextual_modifier() {
                return None;
            }
        }
        // The modifier token itself has already been consumed above.
        let id = self
            .arena
            .alloc_token(kind, pos, self.scanner.full_start_pos(), NodeFlags::NONE);
        Some(self.finish_node(id, pos))
    }

    /// tsc parseModifiers: decorators and modifiers interleave in one list
    /// (leading decorators, modifiers, then the trailing-decorator recovery).
    fn parse_modifiers(
        &mut self,
        allow_decorators: bool,
        permit_const_as_modifier: bool,
        stop_on_start_of_class_static_block: bool,
    ) -> Option<crate::NodeArrayId> {
        let pos = self.node_pos();
        let mark = self.start_node_list();
        let mut has_seen_static_modifier = false;
        let mut has_leading_modifier = false;
        let mut has_trailing_decorator = false;

        if allow_decorators && self.token() == SyntaxKind::AtToken {
            while let Some(decorator) = self.try_parse_decorator() {
                self.node_stack.push(decorator);
            }
        }
        while let Some(modifier) = self.try_parse_modifier(
            has_seen_static_modifier,
            permit_const_as_modifier,
            stop_on_start_of_class_static_block,
        ) {
            if self.arena.node(modifier).kind == SyntaxKind::StaticKeyword {
                has_seen_static_modifier = true;
            }
            self.node_stack.push(modifier);
            has_leading_modifier = true;
        }
        if has_leading_modifier && allow_decorators && self.token() == SyntaxKind::AtToken {
            while let Some(decorator) = self.try_parse_decorator() {
                self.node_stack.push(decorator);
                has_trailing_decorator = true;
            }
        }
        if has_trailing_decorator {
            while let Some(modifier) = self.try_parse_modifier(
                has_seen_static_modifier,
                permit_const_as_modifier,
                stop_on_start_of_class_static_block,
            ) {
                if self.arena.node(modifier).kind == SyntaxKind::StaticKeyword {
                    has_seen_static_modifier = true;
                }
                self.node_stack.push(modifier);
            }
        }
        if self.node_stack.len() == mark {
            self.truncate_node_list(mark);
            None
        } else {
            Some(self.finish_node_list(
                mark,
                pos,
                self.node_pos(),
                false,
                crate::NodeArrayRole::Modifiers,
            ))
        }
    }

    fn parse_modifiers_for_arrow_function(&mut self) -> Option<crate::NodeArrayId> {
        if self.token() != SyntaxKind::AsyncKeyword {
            return None;
        }
        let pos = self.node_pos();
        let modifier = self.parse_token_node();
        let end = self.arena.node(modifier).end as usize;
        Some(self.arena.alloc_array(
            &[modifier],
            pos,
            end,
            false,
            crate::NodeArrayRole::Modifiers,
        ))
    }

    fn parse_parenthesized_arrow_function_expression(
        &mut self,
        allow_ambiguity: bool,
        allow_return_type_in_arrow_function: bool,
    ) -> Option<NodeId> {
        let pos = self.node_pos();
        let modifiers = self.parse_modifiers_for_arrow_function();
        let is_async = modifiers.is_some();
        let type_parameters = self.parse_type_parameters();

        let parameters: crate::NodeArrayId;
        if !self.parse_expected(SyntaxKind::OpenParenToken, None) {
            if !allow_ambiguity {
                return None;
            }
            // tsc createMissingList
            parameters = self.arena.missing_array(self.node_pos());
        } else {
            match self.parse_parameters_worker(false, is_async, allow_ambiguity) {
                Some(list) => parameters = list,
                None if !allow_ambiguity => return None,
                None => parameters = self.arena.empty_array(self.node_pos()),
            }
            if !self.parse_expected(SyntaxKind::CloseParenToken, None) && !allow_ambiguity {
                return None;
            }
        }

        let has_return_colon = self.token() == SyntaxKind::ColonToken;
        let r#type = self.parse_return_type(SyntaxKind::ColonToken, false);
        if let Some(return_type) = r#type {
            if !allow_ambiguity && self.type_has_arrow_function_blocking_parse_error(return_type) {
                return None;
            }
        }
        // A JSDoc function type as the (unwrapped) return type means the `=>`
        // belongs to that type, not to an arrow body.
        let mut unwrapped_type = r#type;
        while let Some(current) = unwrapped_type {
            match &self.arena.node(current).data() {
                NodeData::ParenthesizedType(data) => unwrapped_type = data.r#type,
                _ => break,
            }
        }
        let has_jsdoc_function_type = unwrapped_type
            .is_some_and(|current| self.arena.node(current).kind == SyntaxKind::JSDocFunctionType);
        if !allow_ambiguity
            && self.token() != SyntaxKind::EqualsGreaterThanToken
            && (has_jsdoc_function_type || self.token() != SyntaxKind::OpenBraceToken)
        {
            return None;
        }

        let last_token = self.token();
        let equals_greater_than_token =
            self.parse_expected_token(SyntaxKind::EqualsGreaterThanToken, None);
        let body = if matches!(
            last_token,
            SyntaxKind::EqualsGreaterThanToken | SyntaxKind::OpenBraceToken
        ) {
            self.parse_arrow_function_expression_body(is_async, allow_return_type_in_arrow_function)
        } else {
            let is_identifier = self.is_identifier();
            self.create_identifier_node(is_identifier, None, None)
        };

        // `a ? (b): c => d` — inside a conditional's whenTrue an arrow with a
        // return type must be followed by the conditional's own colon.
        if !allow_return_type_in_arrow_function
            && has_return_colon
            && self.token() != SyntaxKind::ColonToken
        {
            return None;
        }

        Some(self.finish_node_data(
            NodeData::ArrowFunction(ArrowFunctionData {
                modifiers,
                r#type,
                type_parameters,
                parameters: Some(parameters),
                equals_greater_than_token: Some(equals_greater_than_token),
                body: Some(body),
            }),
            pos,
        ))
    }

    fn parse_simple_arrow_function_expression(
        &mut self,
        pos: usize,
        identifier: NodeId,
        allow_return_type_in_arrow_function: bool,
        async_modifier: Option<crate::NodeArrayId>,
    ) -> NodeId {
        debug_assert_eq!(self.token(), SyntaxKind::EqualsGreaterThanToken);
        let identifier_pos = self.arena.node(identifier).pos as usize;
        let parameter = self.finish_node_data(
            NodeData::Parameter(ParameterData {
                modifiers: None,
                dot_dot_dot_token: None,
                name: Some(identifier),
                question_token: None,
                r#type: None,
                initializer: None,
            }),
            identifier_pos,
        );
        let parameter_node = self.arena.node(parameter);
        let (parameter_pos, parameter_end) =
            (parameter_node.pos as usize, parameter_node.end as usize);
        let parameters = self.arena.alloc_array(
            &[parameter],
            parameter_pos,
            parameter_end,
            false,
            crate::NodeArrayRole::Children,
        );
        let equals_greater_than_token =
            self.parse_expected_token(SyntaxKind::EqualsGreaterThanToken, None);
        let body = self.parse_arrow_function_expression_body(
            async_modifier.is_some(),
            allow_return_type_in_arrow_function,
        );
        self.finish_node_data(
            NodeData::ArrowFunction(ArrowFunctionData {
                modifiers: async_modifier,
                r#type: None,
                type_parameters: None,
                parameters: Some(parameters),
                equals_greater_than_token: Some(equals_greater_than_token),
                body: Some(body),
            }),
            pos,
        )
    }

    fn parse_arrow_function_expression_body(
        &mut self,
        is_async: bool,
        allow_return_type_in_arrow_function: bool,
    ) -> NodeId {
        if self.token() == SyntaxKind::OpenBraceToken {
            return self.parse_function_block(false, is_async, false, None);
        }
        if self.token() != SyntaxKind::SemicolonToken
            && self.token() != SyntaxKind::FunctionKeyword
            && self.token() != SyntaxKind::ClassKeyword
            && self.is_start_of_statement()
            && !self.is_start_of_expression_statement()
        {
            return self.parse_function_block(false, is_async, true, None);
        }
        let saved_yield_context = self.in_yield_context();
        self.set_yield_context(false);
        let node = if is_async {
            self.do_in_context(NodeFlags::AWAIT_CONTEXT, NodeFlags::NONE, |parser| {
                parser.parse_assignment_expression_or_higher(allow_return_type_in_arrow_function)
            })
        } else {
            self.do_in_context(NodeFlags::NONE, NodeFlags::AWAIT_CONTEXT, |parser| {
                parser.parse_assignment_expression_or_higher(allow_return_type_in_arrow_function)
            })
        };
        self.set_yield_context(saved_yield_context);
        node
    }

    fn is_start_of_expression_statement(&mut self) -> bool {
        self.token() != SyntaxKind::OpenBraceToken
            && self.token() != SyntaxKind::FunctionKeyword
            && self.token() != SyntaxKind::ClassKeyword
            && self.token() != SyntaxKind::AtToken
            && self.is_start_of_expression()
    }

    fn parse_binary_expression_or_higher(&mut self, precedence: i32) -> NodeId {
        let pos = self.node_pos();
        let left_operand = self.parse_unary_expression_or_higher();
        self.parse_binary_expression_rest(precedence, left_operand, pos)
    }

    #[inline(always)]
    fn parse_binary_expression_rest(
        &mut self,
        precedence: i32,
        left_operand: NodeId,
        pos: usize,
    ) -> NodeId {
        #[cfg(test)]
        if tests::original_expression_path_enabled() {
            return self.parse_binary_expression_rest_worker(precedence, left_operand, pos);
        }
        // GreaterThan remains a continuation: its re-scan can change the token.
        if EXPRESSION_CONTINUATIONS[self.token() as usize] & 4 == 0 {
            return left_operand;
        }
        self.parse_binary_expression_rest_worker(precedence, left_operand, pos)
    }

    #[inline(never)]
    fn parse_binary_expression_rest_worker(
        &mut self,
        precedence: i32,
        mut left_operand: NodeId,
        pos: usize,
    ) -> NodeId {
        let mut last_operand = left_operand;
        loop {
            self.scanner.re_scan_greater_token();
            let new_precedence = get_binary_operator_precedence(self.token());
            if !should_consume_binary_operator(self.token(), new_precedence, precedence) {
                break;
            }
            if self.token() == SyntaxKind::InKeyword && self.in_disallow_in_context() {
                break;
            }
            if matches!(
                self.token(),
                SyntaxKind::AsKeyword | SyntaxKind::SatisfiesKeyword
            ) {
                if self.scanner.has_preceding_line_break() {
                    break;
                }
                let keyword_kind = self.token();
                self.next_token();
                // tsgo parseBinaryExpressionRest (parser.go:4686-4703): in
                // `a ## b as T $$ c`, stop when `$$` would bind before `##`
                // once the assertion is erased (TypeScript issue 63527).
                let last_precedence = match &self.arena.node(last_operand).data() {
                    NodeData::BinaryExpression(data) => data
                        .operator_token
                        .map_or(OPERATOR_PRECEDENCE_HIGHEST, |operator| {
                            get_binary_operator_precedence(self.arena.node(operator).kind)
                        }),
                    _ => OPERATOR_PRECEDENCE_HIGHEST,
                };
                let r#type = self.parse_type();
                left_operand = if keyword_kind == SyntaxKind::SatisfiesKeyword {
                    self.make_satisfies_expression(left_operand, r#type)
                } else {
                    self.make_as_expression(left_operand, r#type)
                };
                self.scanner.re_scan_greater_token();
                let next_precedence = get_binary_operator_precedence(self.token());
                if should_consume_binary_operator(self.token(), next_precedence, last_precedence) {
                    break;
                }
            } else {
                let operator_token = self.parse_token_node();
                let right = self.parse_binary_expression_or_higher(new_precedence);
                left_operand =
                    self.make_binary_expression(left_operand, operator_token, right, pos);
                last_operand = left_operand;
            }
        }
        left_operand
    }

    fn make_binary_expression(
        &mut self,
        left: NodeId,
        operator_token: NodeId,
        right: NodeId,
        pos: usize,
    ) -> NodeId {
        self.finish_node_data(
            NodeData::BinaryExpression(BinaryExpressionData {
                left: Some(left),
                operator_token: Some(operator_token),
                right: Some(right),
            }),
            pos,
        )
    }

    fn make_as_expression(&mut self, left: NodeId, r#type: NodeId) -> NodeId {
        let pos = self.arena.node(left).pos as usize;
        self.finish_node_data(
            NodeData::AsExpression(AsExpressionData {
                expression: Some(left),
                r#type: Some(r#type),
            }),
            pos,
        )
    }

    fn make_satisfies_expression(&mut self, left: NodeId, r#type: NodeId) -> NodeId {
        let pos = self.arena.node(left).pos as usize;
        self.finish_node_data(
            NodeData::SatisfiesExpression(SatisfiesExpressionData {
                expression: Some(left),
                r#type: Some(r#type),
            }),
            pos,
        )
    }

    #[inline(always)]
    fn parse_unary_expression_or_higher(&mut self) -> NodeId {
        #[cfg(test)]
        if tests::original_expression_path_enabled() {
            return self.original_parse_unary_expression_or_higher();
        }
        if self.is_update_expression() {
            let pos = self.node_pos();
            let expression = self.parse_update_expression();
            if self.token() == SyntaxKind::AsteriskAsteriskToken {
                let precedence = get_binary_operator_precedence(self.token());
                return self.parse_binary_expression_rest(precedence, expression, pos);
            }
            return expression;
        }
        self.parse_non_update_unary_expression()
    }

    #[inline(never)]
    fn parse_non_update_unary_expression(&mut self) -> NodeId {
        let unary_operator = self.token();
        let start = self.scanner.token_start();
        let simple_unary_expression = self.parse_simple_unary_expression();
        if self.token() == SyntaxKind::AsteriskAsteriskToken {
            let node = self.arena.node(simple_unary_expression);
            let end = node.end as usize;
            if node.kind == SyntaxKind::TypeAssertionExpression {
                self.parse_error_at_position(
                    start,
                    end.saturating_sub(start),
                    &gen::A_type_assertion_expression_is_not_allowed_in_the_left_hand_side_of_an_exponentiation_expression_Consider_enclosing_the_expression_in_parentheses,
                    &[],
                );
            } else {
                self.parse_error_at_position(
                    start,
                    end.saturating_sub(start),
                    &gen::An_unary_expression_with_the_0_operator_is_not_allowed_in_the_left_hand_side_of_an_exponentiation_expression_Consider_enclosing_the_expression_in_parentheses,
                    &[&token_to_string(unary_operator)],
                );
            }
        }
        simple_unary_expression
    }

    fn is_update_expression(&self) -> bool {
        match self.token() {
            SyntaxKind::PlusToken
            | SyntaxKind::MinusToken
            | SyntaxKind::TildeToken
            | SyntaxKind::ExclamationToken
            | SyntaxKind::DeleteKeyword
            | SyntaxKind::TypeOfKeyword
            | SyntaxKind::VoidKeyword
            | SyntaxKind::AwaitKeyword => false,
            SyntaxKind::LessThanToken => self.language_variant == LanguageVariant::Jsx,
            _ => true,
        }
    }

    fn parse_simple_unary_expression(&mut self) -> NodeId {
        match self.token() {
            SyntaxKind::PlusToken
            | SyntaxKind::MinusToken
            | SyntaxKind::TildeToken
            | SyntaxKind::ExclamationToken => self.parse_prefix_unary_expression(),
            SyntaxKind::DeleteKeyword => self.parse_delete_expression(),
            SyntaxKind::TypeOfKeyword => self.parse_type_of_expression(),
            SyntaxKind::VoidKeyword => self.parse_void_expression(),
            SyntaxKind::LessThanToken => {
                if self.language_variant == LanguageVariant::Jsx {
                    return self.parse_jsx_element_or_self_closing_element_or_fragment(
                        true, None, None, true,
                    );
                }
                self.parse_type_assertion()
            }
            SyntaxKind::AwaitKeyword if self.is_await_expression() => self.parse_await_expression(),
            _ => self.parse_update_expression(),
        }
    }

    fn parse_type_assertion(&mut self) -> NodeId {
        debug_assert!(self.language_variant != LanguageVariant::Jsx);
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::LessThanToken, None);
        let r#type = self.parse_type();
        self.parse_expected(SyntaxKind::GreaterThanToken, None);
        let expression = self.parse_simple_unary_expression();
        self.finish_node_data(
            NodeData::TypeAssertionExpression(TypeAssertionExpressionData {
                r#type: Some(r#type),
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_prefix_unary_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        let operator = self.token();
        self.next_token();
        let operand = self.parse_simple_unary_expression();
        self.finish_node_data(
            NodeData::PrefixUnaryExpression(PrefixUnaryExpressionData {
                operator,
                operand: Some(operand),
            }),
            pos,
        )
    }

    fn parse_delete_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        let expression = self.parse_simple_unary_expression();
        self.finish_node_data(
            NodeData::DeleteExpression(DeleteExpressionData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_type_of_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        let expression = self.parse_simple_unary_expression();
        self.finish_node_data(
            NodeData::TypeOfExpression(TypeOfExpressionData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_void_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        let expression = self.parse_simple_unary_expression();
        self.finish_node_data(
            NodeData::VoidExpression(VoidExpressionData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_await_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        let expression = self.parse_simple_unary_expression();
        self.finish_node_data(
            NodeData::AwaitExpression(AwaitExpressionData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    #[inline(always)]
    fn parse_update_expression(&mut self) -> NodeId {
        #[cfg(test)]
        if tests::original_expression_path_enabled() {
            return self.original_parse_update_expression();
        }
        if matches!(
            self.token(),
            SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
        ) || self.language_variant == LanguageVariant::Jsx
            && self.token() == SyntaxKind::LessThanToken
        {
            if let Some(expression) = self.parse_update_expression_head() {
                return expression;
            }
        }
        let expression = self.parse_left_hand_side_expression_or_higher();
        if matches!(
            self.token(),
            SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
        ) && !self.scanner.has_preceding_line_break()
        {
            return self.parse_postfix_unary_expression(expression);
        }
        expression
    }

    #[inline(never)]
    fn parse_update_expression_head(&mut self) -> Option<NodeId> {
        if matches!(
            self.token(),
            SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
        ) {
            let pos = self.node_pos();
            let operator = self.token();
            self.next_token();
            let operand = self.parse_left_hand_side_expression_or_higher();
            return Some(self.finish_node_data(
                NodeData::PrefixUnaryExpression(PrefixUnaryExpressionData {
                    operator,
                    operand: Some(operand),
                }),
                pos,
            ));
        } else if self.language_variant == LanguageVariant::Jsx
            && self.token() == SyntaxKind::LessThanToken
            && self
                .look_ahead(|parser| parser.next_token_is_identifier_or_keyword_or_greater_than())
        {
            return Some(
                self.parse_jsx_element_or_self_closing_element_or_fragment(true, None, None, false),
            );
        }

        None
    }

    #[inline(never)]
    fn parse_postfix_unary_expression(&mut self, expression: NodeId) -> NodeId {
        let operator = self.token();
        self.next_token();
        self.finish_node_data(
            NodeData::PostfixUnaryExpression(PostfixUnaryExpressionData {
                operator,
                operand: Some(expression),
            }),
            self.arena.node(expression).pos as usize,
        )
    }

    /// tsc parseJsxElementOrSelfClosingElementOrFragment.
    fn parse_jsx_element_or_self_closing_element_or_fragment(
        &mut self,
        in_expression_context: bool,
        top_invalid_node_position: Option<usize>,
        opening_tag: Option<NodeId>,
        must_be_unary: bool,
    ) -> NodeId {
        let pos = self.node_pos();
        let opening = self
            .parse_jsx_opening_or_self_closing_element_or_opening_fragment(in_expression_context);
        let result = match self.arena.node(opening).kind {
            SyntaxKind::JsxOpeningElement => {
                let opening_tag_name = self.jsx_opening_element_tag_name(opening);
                let mut children = self.parse_jsx_children(opening);
                let closing_element;

                // The last child owns a closing tag that actually matches OUR
                // opening tag: give the child a synthetic empty closing element
                // and adopt its closing element as ours.
                let last_child = self.arena.node_array(children).nodes.last().copied();
                let rebalance = last_child.and_then(|last| {
                    let (last_opening, last_children, last_closing) = {
                        let data = self.arena.node(last).data().as_jsx_element()?;
                        (data.opening_element?, data.children?, data.closing_element?)
                    };
                    let last_open_tag = self.jsx_opening_element_tag_name(last_opening);
                    let last_close_tag = self.jsx_closing_element_tag_name(last_closing);
                    if !crate::utilities::tag_names_are_equivalent(
                        &self.arena,
                        last_open_tag,
                        last_close_tag,
                    ) && crate::utilities::tag_names_are_equivalent(
                        &self.arena,
                        opening_tag_name,
                        last_close_tag,
                    ) {
                        Some((last_opening, last_children, last_closing))
                    } else {
                        None
                    }
                });
                if let Some((last_opening, last_children, last_closing)) = rebalance {
                    let end = self.arena.node_array(last_children).end as usize;
                    let empty_identifier = self.arena.alloc_node(
                        NodeData::Identifier(IdentifierData {
                            escaped_text: tsc_types::EscapedName::from_identifier_escaped_text(""),
                        }),
                        end,
                        end,
                        NodeFlags::NONE,
                    );
                    let empty_identifier = self.finish_node_at(empty_identifier, end, end);
                    let synthetic_closing = self.arena.alloc_node(
                        NodeData::JsxClosingElement(JsxClosingElementData {
                            tag_name: Some(empty_identifier),
                        }),
                        end,
                        end,
                        NodeFlags::NONE,
                    );
                    let synthetic_closing = self.finish_node_at(synthetic_closing, end, end);
                    let new_last_pos = self.arena.node(last_opening).pos as usize;
                    let new_last = self.arena.alloc_node(
                        NodeData::JsxElement(JsxElementData {
                            opening_element: Some(last_opening),
                            children: Some(last_children),
                            closing_element: Some(synthetic_closing),
                        }),
                        new_last_pos,
                        end,
                        NodeFlags::NONE,
                    );
                    let new_last = self.finish_node_at(new_last, new_last_pos, end);

                    let mark = self.start_node_list();
                    let array = self.arena.node_array(children);
                    let children_pos = array.pos as usize;
                    self.node_stack.extend_from_slice(array.nodes);
                    *self.node_stack[mark..]
                        .last_mut()
                        .expect("rebalance only fires on a non-empty child list") = new_last;
                    children = self.finish_node_list(
                        mark,
                        children_pos,
                        end,
                        false,
                        crate::NodeArrayRole::Children,
                    );
                    closing_element = last_closing;
                } else {
                    closing_element =
                        self.parse_jsx_closing_element(opening, in_expression_context);
                    let closing_tag_name = self.jsx_closing_element_tag_name(closing_element);
                    if !crate::utilities::tag_names_are_equivalent(
                        &self.arena,
                        opening_tag_name,
                        closing_tag_name,
                    ) {
                        let outer_tag_matches = opening_tag.is_some_and(|outer| {
                            self.arena.node(outer).kind == SyntaxKind::JsxOpeningElement
                                && crate::utilities::tag_names_are_equivalent(
                                    &self.arena,
                                    closing_tag_name,
                                    self.jsx_opening_element_tag_name(outer),
                                )
                        });
                        if let Some(opening_tag_name) = opening_tag_name {
                            let opening_tag_text = self.text_of_node(opening_tag_name);
                            if outer_tag_matches {
                                self.parse_error_at_range(
                                    opening_tag_name,
                                    &gen::JSX_element_0_has_no_corresponding_closing_tag,
                                    &[&opening_tag_text],
                                );
                            } else if let Some(closing_tag_name) = closing_tag_name {
                                self.parse_error_at_range(
                                    closing_tag_name,
                                    &gen::Expected_corresponding_JSX_closing_tag_for_0,
                                    &[&opening_tag_text],
                                );
                            }
                        }
                    }
                }
                self.finish_node_data(
                    NodeData::JsxElement(JsxElementData {
                        opening_element: Some(opening),
                        children: Some(children),
                        closing_element: Some(closing_element),
                    }),
                    pos,
                )
            }
            SyntaxKind::JsxOpeningFragment => {
                let children = self.parse_jsx_children(opening);
                let closing_fragment = self.parse_jsx_closing_fragment(in_expression_context);
                self.finish_node_data(
                    NodeData::JsxFragment(JsxFragmentData {
                        opening_fragment: Some(opening),
                        children: Some(children),
                        closing_fragment: Some(closing_fragment),
                    }),
                    pos,
                )
            }
            _ => {
                debug_assert_eq!(
                    self.arena.node(opening).kind,
                    SyntaxKind::JsxSelfClosingElement
                );
                opening
            }
        };
        // A sibling element at the top level: parse it and glue both together
        // with a synthetic comma so only one error is reported.
        if !must_be_unary && in_expression_context && self.token() == SyntaxKind::LessThanToken {
            let top_bad_pos =
                top_invalid_node_position.unwrap_or(self.arena.node(result).pos as usize);
            let invalid_element = self.try_parse(|parser| {
                Some(
                    parser.parse_jsx_element_or_self_closing_element_or_fragment(
                        true,
                        Some(top_bad_pos),
                        None,
                        false,
                    ),
                )
            });
            if let Some(invalid_element) = invalid_element {
                let operator_token =
                    self.create_missing_node(SyntaxKind::CommaToken, false, None, &[]);
                let invalid_pos = self.arena.node(invalid_element).pos;
                let invalid_end = self.arena.node(invalid_element).end as usize;
                {
                    let operator = self.arena.node_mut_preserving_kind(operator_token);
                    operator.pos = invalid_pos;
                    operator.end = invalid_pos;
                }
                let start = crate::scanner::skip_trivia(self.scanner.text(), top_bad_pos);
                self.parse_error_at(
                    start,
                    invalid_end,
                    &gen::JSX_expressions_must_have_one_parent_element,
                    &[],
                );
                return self.make_binary_expression(result, operator_token, invalid_element, pos);
            }
        }
        result
    }

    /// tsc parseJsxText.
    fn parse_jsx_text(&mut self) -> NodeId {
        let pos = self.node_pos();
        let text = self.arena.push_text_str(self.scanner.token_value_str());
        let contains_only_trivia_white_spaces = self.token() == SyntaxKind::JsxTextAllWhiteSpaces;
        self.scan_jsx_text();
        self.finish_node_data(
            NodeData::JsxText(JsxTextData {
                text,
                contains_only_trivia_white_spaces,
            }),
            pos,
        )
    }

    /// tsc parseJsxChild.
    fn parse_jsx_child(&mut self, opening_tag: NodeId, token: SyntaxKind) -> Option<NodeId> {
        match token {
            SyntaxKind::EndOfFileToken => {
                if self.arena.node(opening_tag).kind == SyntaxKind::JsxOpeningFragment {
                    self.parse_error_at_range(
                        opening_tag,
                        &gen::JSX_fragment_has_no_corresponding_closing_tag,
                        &[],
                    );
                } else if let Some(tag) = self.jsx_opening_element_tag_name(opening_tag) {
                    let (tag_pos, tag_end) = {
                        let node = self.arena.node(tag);
                        (node.pos as usize, node.end as usize)
                    };
                    let start =
                        crate::scanner::skip_trivia(self.scanner.text(), tag_pos).min(tag_end);
                    let tag_text = self.text_of_node(tag);
                    self.parse_error_at(
                        start,
                        tag_end,
                        &gen::JSX_element_0_has_no_corresponding_closing_tag,
                        &[&tag_text],
                    );
                }
                None
            }
            SyntaxKind::LessThanSlashToken | SyntaxKind::ConflictMarkerTrivia => None,
            SyntaxKind::JsxText | SyntaxKind::JsxTextAllWhiteSpaces => Some(self.parse_jsx_text()),
            SyntaxKind::OpenBraceToken => self.parse_jsx_expression(false),
            SyntaxKind::LessThanToken => {
                Some(self.parse_jsx_element_or_self_closing_element_or_fragment(
                    false,
                    None,
                    Some(opening_tag),
                    false,
                ))
            }
            _ => unreachable!("parseJsxChild: unexpected token {token:?}"),
        }
    }

    /// tsc parseJsxChildren.
    fn parse_jsx_children(&mut self, opening_tag: NodeId) -> crate::NodeArrayId {
        let mark = self.start_node_list();
        let list_pos = self.node_pos();
        let save_parsing_context = self.parsing_context;
        self.parsing_context |= ParsingContext::JsxChildren.bit();
        loop {
            let token = self.re_scan_jsx_token();
            let Some(child) = self.parse_jsx_child(opening_tag, token) else {
                break;
            };
            self.node_stack.push(child);
            if self.arena.node(opening_tag).kind == SyntaxKind::JsxOpeningElement {
                if let Some((child_open_tag, child_close_tag)) = self.jsx_element_tag_names(child) {
                    let opening_tag_name = self.jsx_opening_element_tag_name(opening_tag);
                    if !crate::utilities::tag_names_are_equivalent(
                        &self.arena,
                        child_open_tag,
                        child_close_tag,
                    ) && crate::utilities::tag_names_are_equivalent(
                        &self.arena,
                        opening_tag_name,
                        child_close_tag,
                    ) {
                        break;
                    }
                }
            }
        }
        self.parsing_context = save_parsing_context;
        self.finish_node_list(
            mark,
            list_pos,
            self.node_pos(),
            false,
            crate::NodeArrayRole::Children,
        )
    }

    /// tsc parseJsxAttributes.
    fn parse_jsx_attributes(&mut self) -> NodeId {
        let pos = self.node_pos();
        let properties = self.parse_list(ParsingContext::JsxAttributes, |parser| {
            Some(parser.parse_jsx_attribute())
        });
        self.finish_node_data(
            NodeData::JsxAttributes(JsxAttributesData {
                properties: Some(properties),
            }),
            pos,
        )
    }

    /// tsc parseJsxOpeningOrSelfClosingElementOrOpeningFragment.
    fn parse_jsx_opening_or_self_closing_element_or_opening_fragment(
        &mut self,
        in_expression_context: bool,
    ) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::LessThanToken, None);
        if self.token() == SyntaxKind::GreaterThanToken {
            self.scan_jsx_text();
            let id = self.arena.alloc_token(
                SyntaxKind::JsxOpeningFragment,
                pos,
                self.scanner.full_start_pos(),
                NodeFlags::NONE,
            );
            return self.finish_node(id, pos);
        }
        let tag_name = self.parse_jsx_element_name();
        // tsc: no type arguments on JSX tags in JavaScript files.
        let type_arguments = if self.javascript_file {
            None
        } else {
            self.try_parse_type_arguments()
        };
        let attributes = self.parse_jsx_attributes();
        if self.token() == SyntaxKind::GreaterThanToken {
            self.scan_jsx_text();
            self.finish_node_data(
                NodeData::JsxOpeningElement(JsxOpeningElementData {
                    tag_name: Some(tag_name),
                    type_arguments,
                    attributes: Some(attributes),
                }),
                pos,
            )
        } else {
            self.parse_expected(SyntaxKind::SlashToken, None);
            if self.parse_expected_without_advancing(SyntaxKind::GreaterThanToken, None) {
                if in_expression_context {
                    self.next_token();
                } else {
                    self.scan_jsx_text();
                }
            }
            self.finish_node_data(
                NodeData::JsxSelfClosingElement(JsxSelfClosingElementData {
                    tag_name: Some(tag_name),
                    type_arguments,
                    attributes: Some(attributes),
                }),
                pos,
            )
        }
    }

    /// tsc parseJsxElementName.
    fn parse_jsx_element_name(&mut self) -> NodeId {
        let pos = self.node_pos();
        let initial = self.parse_jsx_tag_name();
        if self.arena.node(initial).kind == SyntaxKind::JsxNamespacedName {
            return initial;
        }
        let mut expression = initial;
        while self.parse_optional(SyntaxKind::DotToken) {
            let name = self.parse_right_side_of_dot(true, false, false);
            expression = self.finish_node_data(
                NodeData::PropertyAccessExpression(PropertyAccessExpressionData {
                    expression: Some(expression),
                    question_dot_token: None,
                    name: Some(name),
                }),
                pos,
            );
        }
        expression
    }

    /// tsc parseJsxTagName.
    fn parse_jsx_tag_name(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.scan_jsx_identifier();
        let is_this = self.token() == SyntaxKind::ThisKeyword;
        let tag_name = self.parse_identifier_name_error_on_unicode_escape_sequence();
        if self.parse_optional(SyntaxKind::ColonToken) {
            self.scan_jsx_identifier();
            let name = self.parse_identifier_name_error_on_unicode_escape_sequence();
            return self.finish_node_data(
                NodeData::JsxNamespacedName(JsxNamespacedNameData {
                    namespace: Some(tag_name),
                    name: Some(name),
                }),
                pos,
            );
        }
        if is_this {
            let id = self.arena.alloc_token(
                SyntaxKind::ThisKeyword,
                pos,
                self.scanner.full_start_pos(),
                NodeFlags::NONE,
            );
            self.finish_node(id, pos)
        } else {
            tag_name
        }
    }

    /// tsc parseJsxExpression.
    fn parse_jsx_expression(&mut self, in_expression_context: bool) -> Option<NodeId> {
        let pos = self.node_pos();
        if !self.parse_expected(SyntaxKind::OpenBraceToken, None) {
            return None;
        }
        let mut dot_dot_dot_token = None;
        let mut expression = None;
        if self.token() != SyntaxKind::CloseBraceToken {
            if !in_expression_context {
                dot_dot_dot_token = self.parse_optional_token(SyntaxKind::DotDotDotToken);
            }
            expression = Some(self.parse_expression());
        }
        if in_expression_context {
            self.parse_expected(SyntaxKind::CloseBraceToken, None);
        } else if self.parse_expected_without_advancing(SyntaxKind::CloseBraceToken, None) {
            self.scan_jsx_text();
        }
        Some(self.finish_node_data(
            NodeData::JsxExpression(JsxExpressionData {
                dot_dot_dot_token,
                expression,
            }),
            pos,
        ))
    }

    /// tsc parseJsxAttribute.
    fn parse_jsx_attribute(&mut self) -> NodeId {
        if self.token() == SyntaxKind::OpenBraceToken {
            return self.parse_jsx_spread_attribute();
        }
        let pos = self.node_pos();
        let name = self.parse_jsx_attribute_name();
        let initializer = self.parse_jsx_attribute_value();
        self.finish_node_data(
            NodeData::JsxAttribute(JsxAttributeData {
                name: Some(name),
                initializer,
            }),
            pos,
        )
    }

    /// tsc parseJsxAttributeValue.
    fn parse_jsx_attribute_value(&mut self) -> Option<NodeId> {
        if self.token() == SyntaxKind::EqualsToken {
            if self.scan_jsx_attribute_value() == SyntaxKind::StringLiteral {
                return Some(self.parse_string_literal());
            }
            if self.token() == SyntaxKind::OpenBraceToken {
                return self.parse_jsx_expression(true);
            }
            if self.token() == SyntaxKind::LessThanToken {
                // tsgo (#64470): an attribute value is a single JsxAttributeValue,
                // so the sibling-element recovery may not wrap it in a synthetic
                // binary expression.
                return Some(self.parse_jsx_element_or_self_closing_element_or_fragment(
                    true, None, None, true,
                ));
            }
            self.parse_error_at_current_token(&gen::or_JSX_element_expected, &[]);
        }
        None
    }

    /// tsc parseJsxAttributeName.
    fn parse_jsx_attribute_name(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.scan_jsx_identifier();
        let attr_name = self.parse_identifier_name_error_on_unicode_escape_sequence();
        if self.parse_optional(SyntaxKind::ColonToken) {
            self.scan_jsx_identifier();
            let name = self.parse_identifier_name_error_on_unicode_escape_sequence();
            return self.finish_node_data(
                NodeData::JsxNamespacedName(JsxNamespacedNameData {
                    namespace: Some(attr_name),
                    name: Some(name),
                }),
                pos,
            );
        }
        attr_name
    }

    /// tsc parseJsxSpreadAttribute.
    fn parse_jsx_spread_attribute(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenBraceToken, None);
        self.parse_expected(SyntaxKind::DotDotDotToken, None);
        let expression = self.parse_expression();
        self.parse_expected(SyntaxKind::CloseBraceToken, None);
        self.finish_node_data(
            NodeData::JsxSpreadAttribute(JsxSpreadAttributeData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    /// tsc parseJsxClosingElement.
    fn parse_jsx_closing_element(&mut self, open: NodeId, in_expression_context: bool) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::LessThanSlashToken, None);
        let tag_name = self.parse_jsx_element_name();
        if self.parse_expected_without_advancing(SyntaxKind::GreaterThanToken, None) {
            let open_tag_name = self.jsx_opening_element_tag_name(open);
            if in_expression_context
                || !crate::utilities::tag_names_are_equivalent(
                    &self.arena,
                    open_tag_name,
                    Some(tag_name),
                )
            {
                self.next_token();
            } else {
                self.scan_jsx_text();
            }
        }
        self.finish_node_data(
            NodeData::JsxClosingElement(JsxClosingElementData {
                tag_name: Some(tag_name),
            }),
            pos,
        )
    }

    /// tsc parseJsxClosingFragment.
    fn parse_jsx_closing_fragment(&mut self, in_expression_context: bool) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::LessThanSlashToken, None);
        if self.parse_expected_without_advancing(
            SyntaxKind::GreaterThanToken,
            Some(&gen::Expected_corresponding_closing_tag_for_JSX_fragment),
        ) {
            if in_expression_context {
                self.next_token();
            } else {
                self.scan_jsx_text();
            }
        }
        let id = self.arena.alloc_token(
            SyntaxKind::JsxClosingFragment,
            pos,
            self.scanner.full_start_pos(),
            NodeFlags::NONE,
        );
        self.finish_node(id, pos)
    }

    /// tsc parseIdentifierNameErrorOnUnicodeEscapeSequence.
    fn parse_identifier_name_error_on_unicode_escape_sequence(&mut self) -> NodeId {
        if self.scanner.has_unicode_escape() || self.scanner.has_extended_unicode_escape() {
            self.parse_error_at_current_token(
                &gen::Unicode_escape_sequence_cannot_appear_here,
                &[],
            );
        }
        self.parse_identifier_name(None)
    }

    fn jsx_opening_element_tag_name(&self, node: NodeId) -> Option<NodeId> {
        match &self.arena.node(node).data() {
            NodeData::JsxOpeningElement(data) => data.tag_name,
            NodeData::JsxSelfClosingElement(data) => data.tag_name,
            _ => None,
        }
    }

    fn jsx_closing_element_tag_name(&self, node: NodeId) -> Option<NodeId> {
        self.arena
            .node(node)
            .data()
            .as_jsx_closing_element()
            .and_then(|data| data.tag_name)
    }

    /// (openingElement.tagName, closingElement.tagName) when `node` is a JsxElement.
    fn jsx_element_tag_names(&self, node: NodeId) -> Option<(Option<NodeId>, Option<NodeId>)> {
        let data = self.arena.node(node).data().as_jsx_element()?;
        let open_tag = data
            .opening_element
            .and_then(|open| self.jsx_opening_element_tag_name(open));
        let close_tag = data
            .closing_element
            .and_then(|close| self.jsx_closing_element_tag_name(close));
        Some((open_tag, close_tag))
    }

    fn is_await_expression(&mut self) -> bool {
        self.token() == SyntaxKind::AwaitKeyword
            && (self.in_await_context()
                || self.look_ahead(|parser| {
                    parser.next_token();
                    parser.is_identifier_or_keyword_or_literal()
                        && !parser.scanner.has_preceding_line_break()
                }))
    }

    fn is_yield_expression(&mut self) -> bool {
        self.token() == SyntaxKind::YieldKeyword
            && (self.in_yield_context()
                || self.look_ahead(|parser| {
                    parser.next_token();
                    parser.is_identifier_or_keyword_or_literal()
                        && !parser.scanner.has_preceding_line_break()
                }))
    }

    fn parse_yield_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        let (asterisk_token, expression) = if !self.scanner.has_preceding_line_break()
            && (self.token() == SyntaxKind::AsteriskToken || self.is_start_of_expression())
        {
            let asterisk_token = self.parse_optional_token(SyntaxKind::AsteriskToken);
            let expression = self.parse_assignment_expression_or_higher(true);
            (asterisk_token, Some(expression))
        } else {
            (None, None)
        };
        self.finish_node_data(
            NodeData::YieldExpression(YieldExpressionData {
                asterisk_token,
                expression,
            }),
            pos,
        )
    }

    /// tsc parseSuperExpression.
    #[inline(never)]
    fn parse_super_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        let mut expression = self.parse_token_node();
        if self.token() == SyntaxKind::LessThanToken {
            let start_pos = self.node_pos();
            let type_arguments = self.try_parse_type_arguments_in_expression();
            if let Some(type_arguments) = type_arguments {
                let end = self.node_pos();
                self.parse_error_at(start_pos, end, &gen::super_may_not_use_type_arguments, &[]);
                if !self.is_template_start_of_tagged_template() {
                    expression = self.finish_node_data(
                        NodeData::ExpressionWithTypeArguments(ExpressionWithTypeArgumentsData {
                            expression: Some(expression),
                            type_arguments: Some(type_arguments),
                        }),
                        pos,
                    );
                }
            }
        }
        if matches!(
            self.token(),
            SyntaxKind::OpenParenToken | SyntaxKind::DotToken | SyntaxKind::OpenBracketToken
        ) {
            return expression;
        }
        self.parse_expected_token(
            SyntaxKind::DotToken,
            Some(&gen::super_must_be_followed_by_an_argument_list_or_member_access),
        );
        let name = self.parse_right_side_of_dot(true, true, true);
        self.finish_node_data(
            NodeData::PropertyAccessExpression(PropertyAccessExpressionData {
                expression: Some(expression),
                question_dot_token: None,
                name: Some(name),
            }),
            pos,
        )
    }

    #[inline(always)]
    fn parse_left_hand_side_expression_or_higher(&mut self) -> NodeId {
        #[cfg(test)]
        if tests::original_expression_path_enabled() {
            return self.original_parse_left_hand_side_expression_or_higher();
        }
        let pos = self.node_pos();
        let expression = if self.token() == SyntaxKind::ImportKeyword {
            self.parse_import_expression(pos)
        } else if self.token() == SyntaxKind::SuperKeyword {
            self.parse_super_expression()
        } else {
            self.parse_member_expression_or_higher()
        };
        self.parse_call_expression_rest(pos, expression)
    }

    #[inline(never)]
    fn parse_import_expression(&mut self, pos: usize) -> NodeId {
        if self.look_ahead(|parser| parser.next_token_is_open_paren_or_less_than()) {
            self.source_flags |= NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT;
            self.parse_token_node()
        } else if self.look_ahead(|parser| parser.next_token_is_dot()) {
            self.next_token();
            self.next_token();
            let name = self.parse_import_meta_property_name();
            let meta = self.finish_node_data(
                NodeData::MetaProperty(MetaPropertyData {
                    keyword_token: SyntaxKind::ImportKeyword,
                    name: Some(name),
                }),
                pos,
            );
            // tsc: `import.defer(...)`/`import.source(...)` (or with
            // `<`) is a phase dynamic import; every other name is
            // import.meta territory.
            if crate::utilities::is_import_phase_meta_property(&self.arena, meta) {
                if matches!(
                    self.token(),
                    SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
                ) {
                    self.source_flags |= NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT;
                }
            } else {
                self.source_flags |= NodeFlags::POSSIBLY_CONTAINS_IMPORT_META;
            }
            meta
        } else {
            self.parse_member_expression_or_higher()
        }
    }

    fn next_token_is_dot(&mut self) -> bool {
        self.next_token() == SyntaxKind::DotToken
    }

    /// tsc parseImportMetaPropertyName.
    fn parse_import_meta_property_name(&mut self) -> NodeId {
        if matches!(
            self.token(),
            SyntaxKind::DeferKeyword | SyntaxKind::SourceKeyword
        ) && self.current_import_phase_modifier().is_none()
        {
            self.parse_error_at_current_token(&gen::Keywords_cannot_contain_escape_characters, &[]);
        }
        self.parse_identifier_name(None)
    }

    fn parse_member_expression_or_higher(&mut self) -> NodeId {
        let pos = self.node_pos();
        let expression = self.parse_primary_expression();
        self.parse_member_expression_rest(pos, expression, true)
    }

    /// tsc-port: parsePrimaryExpression @6.0.3
    /// tsc-hash: e92a10897f8adc50a2093796753180941ccbcc7c2a668d26945058bf0eeb6ecf
    /// tsc-span: _tsc.js:32854-32908
    /// d2: d2:40dbd804982f27d9c2975cbdee99c10e256ba437064ebb8c974d461bc79e28c9
    fn parse_primary_expression(&mut self) -> NodeId {
        match self.token() {
            SyntaxKind::ThisKeyword
            | SyntaxKind::SuperKeyword
            | SyntaxKind::NullKeyword
            | SyntaxKind::TrueKeyword
            | SyntaxKind::FalseKeyword => self.parse_token_node(),
            SyntaxKind::Identifier => self.parse_identifier(),
            SyntaxKind::PrivateIdentifier => self.parse_private_identifier(),
            SyntaxKind::StringLiteral => self.parse_string_literal(),
            SyntaxKind::NumericLiteral => self.parse_numeric_literal(),
            SyntaxKind::BigIntLiteral => self.parse_big_int_literal(),
            SyntaxKind::NoSubstitutionTemplateLiteral => {
                // tsc: an untagged template with invalid parts re-scans WITH
                // error reporting (the initial backtick scan is silent).
                if self.scanner.token_flags_are_invalid() {
                    self.re_scan_template_token(false);
                }
                self.parse_no_substitution_template_literal()
            }
            SyntaxKind::FunctionKeyword => self.parse_function_expression(),
            SyntaxKind::ClassKeyword => self.parse_class_expression(),
            SyntaxKind::NewKeyword => self.parse_new_expression_stub(),
            SyntaxKind::SlashToken | SyntaxKind::SlashEqualsToken => {
                if self.scanner.re_scan_slash_token(false) == SyntaxKind::RegularExpressionLiteral {
                    self.drain_scanner_errors();
                    self.parse_regular_expression_literal()
                } else {
                    let is_identifier = self.is_identifier();
                    self.create_identifier_node(
                        is_identifier,
                        Some(&gen::Expression_expected),
                        None,
                    )
                }
            }
            SyntaxKind::TemplateHead => self.parse_template_expression(false),
            SyntaxKind::OpenParenToken => self.parse_parenthesized_expression(),
            SyntaxKind::OpenBracketToken => self.parse_array_literal_expression(),
            SyntaxKind::OpenBraceToken => self.parse_object_literal_expression(),
            SyntaxKind::AsyncKeyword
                if self.look_ahead(|parser| {
                    parser.next_token() == SyntaxKind::FunctionKeyword
                        && !parser.scanner.has_preceding_line_break()
                }) =>
            {
                self.parse_function_expression()
            }
            SyntaxKind::AtToken => self.parse_decorated_expression(),
            _ => {
                let is_identifier = self.is_identifier();
                self.create_identifier_node(is_identifier, Some(&gen::Expression_expected), None)
            }
        }
    }

    /// tsc parseDecoratedExpression: `@dec class {}` in expression position.
    fn parse_decorated_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        let modifiers = self.parse_modifiers(true, false, false);
        if self.token() == SyntaxKind::ClassKeyword {
            return self.parse_class_declaration_or_expression(pos, modifiers, false);
        }
        let missing = self.create_missing_node(
            SyntaxKind::MissingDeclaration,
            true,
            Some(&gen::Expression_expected),
            &[],
        );
        self.arena.node_mut_preserving_kind(missing).pos = pos as u32;
        if let Some(mut data) = self.arena.node(missing).as_missing_declaration() {
            data.modifiers = modifiers;
            self.arena
                .set_data(missing, NodeData::MissingDeclaration(data));
            self.attach_children(missing);
        }
        missing
    }

    #[inline(always)]
    fn parse_member_expression_rest(
        &mut self,
        pos: usize,
        expression: NodeId,
        allow_optional_chain: bool,
    ) -> NodeId {
        if EXPRESSION_CONTINUATIONS[self.token() as usize] & 1 == 0 {
            return expression;
        }
        self.parse_member_expression_rest_worker(pos, expression, allow_optional_chain)
    }

    #[inline(never)]
    fn parse_member_expression_rest_worker(
        &mut self,
        pos: usize,
        mut expression: NodeId,
        allow_optional_chain: bool,
    ) -> NodeId {
        loop {
            let mut question_dot_token = None;
            let is_property_access = if allow_optional_chain
                && self.is_start_of_optional_property_or_element_access_chain()
            {
                question_dot_token = self.parse_optional_token(SyntaxKind::QuestionDotToken);
                // tsc: `?.` followed by identifier, keyword, or private name.
                token_is_identifier_or_keyword(self.token())
                    || self.token() == SyntaxKind::PrivateIdentifier
            } else {
                self.parse_optional(SyntaxKind::DotToken)
            };

            if is_property_access {
                expression =
                    self.parse_property_access_expression_rest(pos, expression, question_dot_token);
                continue;
            }

            // tsc: in the Decorator context a bare `[` is not element access
            // (it could start a ComputedPropertyName) — but `?.[` is.
            if (question_dot_token.is_some() || !self.in_decorator_context())
                && self.parse_optional(SyntaxKind::OpenBracketToken)
            {
                expression =
                    self.parse_element_access_expression_rest(pos, expression, question_dot_token);
                continue;
            }

            if self.is_template_start_of_tagged_template() {
                let (tag, type_arguments) = if question_dot_token.is_none() {
                    self.split_expression_with_type_arguments(expression)
                } else {
                    (expression, None)
                };
                expression =
                    self.parse_tagged_template_rest(pos, tag, question_dot_token, type_arguments);
                continue;
            }

            if question_dot_token.is_none() {
                if self.token() == SyntaxKind::ExclamationToken
                    && !self.scanner.has_preceding_line_break()
                {
                    self.next_token();
                    expression = self.finish_node_data(
                        NodeData::NonNullExpression(NonNullExpressionData {
                            expression: Some(expression),
                        }),
                        pos,
                    );
                    continue;
                }

                if let Some(type_arguments) = self.try_parse_type_arguments_in_expression() {
                    expression = self.finish_node_data(
                        NodeData::ExpressionWithTypeArguments(ExpressionWithTypeArgumentsData {
                            expression: Some(expression),
                            type_arguments: Some(type_arguments),
                        }),
                        pos,
                    );
                    continue;
                }
            }

            return expression;
        }
    }

    #[inline(always)]
    fn parse_call_expression_rest(&mut self, pos: usize, expression: NodeId) -> NodeId {
        if EXPRESSION_CONTINUATIONS[self.token() as usize] & 2 == 0 {
            return expression;
        }
        self.parse_call_expression_rest_worker(pos, expression)
    }

    #[inline(never)]
    fn parse_call_expression_rest_worker(&mut self, pos: usize, mut expression: NodeId) -> NodeId {
        loop {
            expression = self.parse_member_expression_rest(pos, expression, true);

            let question_dot_token = self.parse_optional_token(SyntaxKind::QuestionDotToken);
            let type_arguments = if question_dot_token.is_some() {
                self.try_parse_type_arguments_in_expression()
            } else {
                None
            };

            if question_dot_token.is_some() && self.is_template_start_of_tagged_template() {
                expression = self.parse_tagged_template_rest(
                    pos,
                    expression,
                    question_dot_token,
                    type_arguments,
                );
                continue;
            }

            if type_arguments.is_some() || self.token() == SyntaxKind::OpenParenToken {
                let (callee, expression_type_arguments) = if question_dot_token.is_none()
                    && self.arena.node(expression).kind == SyntaxKind::ExpressionWithTypeArguments
                {
                    self.split_expression_with_type_arguments(expression)
                } else {
                    (expression, None)
                };
                let arguments = self.parse_argument_list();
                let is_optional_chain =
                    question_dot_token.is_some() || self.try_reparse_optional_chain(callee);
                expression = self.finish_node_with_flags(
                    NodeData::CallExpression(CallExpressionData {
                        expression: Some(callee),
                        question_dot_token,
                        type_arguments: type_arguments.or(expression_type_arguments),
                        arguments: Some(arguments),
                    }),
                    pos,
                    Self::optional_chain_flags(is_optional_chain),
                );
                continue;
            }

            if let Some(question_dot_token) = question_dot_token {
                let name = self.create_missing_node(
                    SyntaxKind::Identifier,
                    false,
                    Some(&gen::Identifier_expected),
                    &[],
                );
                expression = self.finish_node_with_flags(
                    NodeData::PropertyAccessExpression(PropertyAccessExpressionData {
                        expression: Some(expression),
                        question_dot_token: Some(question_dot_token),
                        name: Some(name),
                    }),
                    pos,
                    NodeFlags::OPTIONAL_CHAIN,
                );
            }

            break;
        }

        expression
    }

    /// tsc tryReparseOptionalChain: non-null wrappers over a chain become
    /// chain links retroactively.
    fn try_reparse_optional_chain(&mut self, node: NodeId) -> bool {
        if NodeFlags::from_bits(self.arena.node(node).flags).contains(NodeFlags::OPTIONAL_CHAIN) {
            return true;
        }
        if self.arena.node(node).kind == SyntaxKind::NonNullExpression {
            let inner_expression = |parser: &Self, id: NodeId| match &parser.arena.node(id).data() {
                NodeData::NonNullExpression(data) => data.expression,
                _ => None,
            };
            let mut expression = inner_expression(self, node);
            while let Some(current) = expression {
                if self.arena.node(current).kind != SyntaxKind::NonNullExpression
                    || NodeFlags::from_bits(self.arena.node(current).flags)
                        .contains(NodeFlags::OPTIONAL_CHAIN)
                {
                    break;
                }
                expression = inner_expression(self, current);
            }
            if expression.is_some_and(|current| {
                NodeFlags::from_bits(self.arena.node(current).flags)
                    .contains(NodeFlags::OPTIONAL_CHAIN)
            }) {
                let mut current = node;
                while self.arena.node(current).kind == SyntaxKind::NonNullExpression {
                    self.arena.node_mut_preserving_kind(current).flags |=
                        NodeFlags::OPTIONAL_CHAIN.bits();
                    let Some(next) = inner_expression(self, current) else {
                        break;
                    };
                    current = next;
                }
                return true;
            }
        }
        false
    }

    fn optional_chain_flags(is_optional_chain: bool) -> NodeFlags {
        if is_optional_chain {
            NodeFlags::OPTIONAL_CHAIN
        } else {
            NodeFlags::NONE
        }
    }

    fn parse_property_access_expression_rest(
        &mut self,
        pos: usize,
        expression: NodeId,
        question_dot_token: Option<NodeId>,
    ) -> NodeId {
        let name = self.parse_right_side_of_dot(true, true, true);
        let is_optional_chain =
            question_dot_token.is_some() || self.try_reparse_optional_chain(expression);
        if is_optional_chain && self.arena.node(name).kind == SyntaxKind::PrivateIdentifier {
            self.parse_error_at_range(
                name,
                &gen::An_optional_chain_cannot_contain_private_identifiers,
                &[],
            );
        }
        if self.arena.node(expression).kind == SyntaxKind::ExpressionWithTypeArguments {
            let type_arguments = match &self.arena.node(expression).data() {
                NodeData::ExpressionWithTypeArguments(data) => data.type_arguments,
                _ => None,
            };
            if let Some(type_arguments) = type_arguments {
                let array = self.arena.node_array(type_arguments);
                let start = (array.pos as usize).saturating_sub(1);
                let end = crate::scanner::skip_trivia(self.scanner.text(), array.end as usize) + 1;
                self.parse_error_at(
                    start,
                    end,
                    &gen::An_instantiation_expression_cannot_be_followed_by_a_property_access,
                    &[],
                );
            }
        }
        self.finish_node_with_flags(
            NodeData::PropertyAccessExpression(PropertyAccessExpressionData {
                expression: Some(expression),
                question_dot_token,
                name: Some(name),
            }),
            pos,
            Self::optional_chain_flags(is_optional_chain),
        )
    }

    fn parse_element_access_expression_rest(
        &mut self,
        pos: usize,
        expression: NodeId,
        question_dot_token: Option<NodeId>,
    ) -> NodeId {
        let argument_expression = if self.token() == SyntaxKind::CloseBracketToken {
            self.create_missing_node(
                SyntaxKind::Identifier,
                true,
                Some(&gen::An_element_access_expression_should_take_an_argument),
                &[],
            )
        } else {
            // tsgo creates the missing identifier first and drops it here.
            self.arena.count_dropped_identifier();
            self.allow_in(|parser| parser.parse_expression())
        };
        self.parse_expected(SyntaxKind::CloseBracketToken, None);
        let is_optional_chain =
            question_dot_token.is_some() || self.try_reparse_optional_chain(expression);
        self.finish_node_with_flags(
            NodeData::ElementAccessExpression(ElementAccessExpressionData {
                expression: Some(expression),
                question_dot_token,
                argument_expression: Some(argument_expression),
            }),
            pos,
            Self::optional_chain_flags(is_optional_chain),
        )
    }

    fn parse_tagged_template_rest(
        &mut self,
        pos: usize,
        tag: NodeId,
        question_dot_token: Option<NodeId>,
        type_arguments: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let template = if self.token() == SyntaxKind::NoSubstitutionTemplateLiteral {
            self.scanner.re_scan_template_token(true);
            self.drain_scanner_errors();
            self.parse_no_substitution_template_literal()
        } else {
            self.parse_template_expression(true)
        };
        // tsc: the tagged template joins the chain when the tag is a link.
        let is_optional_chain = question_dot_token.is_some()
            || NodeFlags::from_bits(self.arena.node(tag).flags).contains(NodeFlags::OPTIONAL_CHAIN);
        self.finish_node_with_flags(
            NodeData::TaggedTemplateExpression(TaggedTemplateExpressionData {
                tag: Some(tag),
                question_dot_token,
                type_arguments,
                template: Some(template),
            }),
            pos,
            Self::optional_chain_flags(is_optional_chain),
        )
    }

    fn parse_argument_list(&mut self) -> crate::NodeArrayId {
        self.parse_expected(SyntaxKind::OpenParenToken, None);
        let arguments = self.parse_delimited_list(
            ParsingContext::ArgumentExpressions,
            |parser| Some(parser.parse_argument_expression()),
            false,
        );
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        arguments
    }

    /// tsgo tryParseTypeArgumentsInExpression (parser.go:5332): the cheap
    /// preconditions come before the parser state is saved. Type arguments
    /// never parse in a JavaScript file, and unless the token is `<` (or
    /// `<<`, which the rescan splits) there is nothing to try.
    fn try_parse_type_arguments_in_expression(&mut self) -> Option<crate::NodeArrayId> {
        if self.javascript_file
            || !matches!(
                self.token(),
                SyntaxKind::LessThanToken | SyntaxKind::LessThanLessThanToken
            )
        {
            return None;
        }
        self.try_parse_type_arguments_in_expression_worker()
    }

    #[cold]
    #[inline(never)]
    fn try_parse_type_arguments_in_expression_worker(&mut self) -> Option<crate::NodeArrayId> {
        self.try_parse(|parser| parser.parse_type_arguments_in_expression())
    }

    fn parse_type_arguments_in_expression(&mut self) -> Option<crate::NodeArrayId> {
        if self.scanner.re_scan_less_than_token() != SyntaxKind::LessThanToken {
            return None;
        }
        self.next_token();
        let type_arguments = self.parse_delimited_list(
            ParsingContext::TypeArguments,
            |parser| Some(parser.parse_type()),
            false,
        );
        if self.scanner.re_scan_greater_token() != SyntaxKind::GreaterThanToken {
            return None;
        }
        self.next_token();

        self.can_follow_type_arguments_in_expression()
            .then_some(type_arguments)
    }

    fn can_follow_type_arguments_in_expression(&mut self) -> bool {
        match self.token() {
            SyntaxKind::OpenParenToken
            | SyntaxKind::NoSubstitutionTemplateLiteral
            | SyntaxKind::TemplateHead => true,
            SyntaxKind::LessThanToken
            | SyntaxKind::GreaterThanToken
            | SyntaxKind::PlusToken
            | SyntaxKind::MinusToken => false,
            _ => {
                self.scanner.has_preceding_line_break()
                    || self.is_binary_operator()
                    || !self.is_start_of_expression()
            }
        }
    }

    fn is_start_of_optional_property_or_element_access_chain(&mut self) -> bool {
        self.token() == SyntaxKind::QuestionDotToken
            && self.look_ahead(|parser| {
                parser.next_token();
                // tsc tokenIsIdentifierOrKeyword: includes private names.
                token_is_identifier_or_keyword(parser.token())
                    || parser.token() == SyntaxKind::OpenBracketToken
                    || parser.is_template_start_of_tagged_template()
            })
    }

    fn is_template_start_of_tagged_template(&self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::NoSubstitutionTemplateLiteral | SyntaxKind::TemplateHead
        )
    }

    /// tsc parseRightSideOfDot.
    fn parse_right_side_of_dot(
        &mut self,
        allow_identifier_names: bool,
        allow_private_identifiers: bool,
        allow_unicode_escape_sequence_in_identifier_name: bool,
    ) -> NodeId {
        // A keyword on a fresh line followed by another identifier likely
        // starts the next construct; give the dot a missing name instead.
        if self.scanner.has_preceding_line_break() && token_is_identifier_or_keyword(self.token()) {
            let matches_pattern =
                self.look_ahead(|parser| parser.next_token_is_identifier_or_keyword_on_same_line());
            if matches_pattern {
                return self.create_missing_node(
                    SyntaxKind::Identifier,
                    true,
                    Some(&gen::Identifier_expected),
                    &[],
                );
            }
        }
        if self.token() == SyntaxKind::PrivateIdentifier {
            let node = self.parse_private_identifier();
            return if allow_private_identifiers {
                node
            } else {
                self.create_missing_node(
                    SyntaxKind::Identifier,
                    true,
                    Some(&gen::Identifier_expected),
                    &[],
                )
            };
        }
        if allow_identifier_names {
            return if allow_unicode_escape_sequence_in_identifier_name {
                self.parse_identifier_name(None)
            } else {
                self.parse_identifier_name_error_on_unicode_escape_sequence()
            };
        }
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let id = self.parse_identifier_or_missing();
        self.statement_has_await_identifier = saved_has_await_identifier;
        id
    }

    /// tsc parseIdentifier: an identifier, or a missing node with an error.
    fn parse_identifier_or_missing(&mut self) -> NodeId {
        let is_identifier = self.is_identifier();
        self.create_identifier_node(is_identifier, None, None)
    }

    /// tsc parseIdentifierName: reserved words allowed.
    fn parse_identifier_name(&mut self, message: Option<&'static DiagnosticMessage>) -> NodeId {
        let is_identifier = token_is_identifier_or_keyword(self.token());
        self.create_identifier_node(is_identifier, message, None)
    }

    /// tsc parseEntityName.
    fn parse_entity_name(
        &mut self,
        allow_reserved_words: bool,
        allow_private_name: bool,
        diagnostic: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        let pos = self.node_pos();
        let mut entity = if allow_reserved_words {
            self.parse_identifier_name(diagnostic)
        } else {
            let is_identifier = self.is_identifier();
            self.create_identifier_node(is_identifier, diagnostic, None)
        };
        while self.parse_optional(SyntaxKind::DotToken) {
            if self.token() == SyntaxKind::LessThanToken {
                // The entity is followed by type arguments; the caller
                // (parseTypeReference et al.) picks them up.
                break;
            }
            let right =
                self.parse_right_side_of_dot(allow_reserved_words, allow_private_name, true);
            entity = self.finish_node_data(
                NodeData::QualifiedName(QualifiedNameData {
                    left: Some(entity),
                    right: Some(right),
                }),
                pos,
            );
        }
        entity
    }

    /// tsc-port: parseEntityNameOfTypeReference @6.0.3
    /// tsc-hash: 7140a746a8fa4d2a7c47046886c8bc17cd06a04a4b058c23017b2aa451fe28e7
    /// tsc-span: _tsc.js:30673-30679
    /// d2: d2:3bdd06a01b186e396fede2e298f02bb74b916b1041d39113262740f2bbd21b94
    fn parse_entity_name_of_type_reference(&mut self) -> NodeId {
        self.parse_entity_name(true, false, Some(&gen::Type_expected))
    }

    fn next_token_is_identifier_or_keyword(&mut self) -> bool {
        self.next_token();
        token_is_identifier_or_keyword(self.token())
    }

    fn next_token_is_identifier_or_keyword_on_same_line(&mut self) -> bool {
        self.next_token();
        token_is_identifier_or_keyword(self.token()) && !self.scanner.has_preceding_line_break()
    }

    fn next_token_is_identifier_or_keyword_or_greater_than(&mut self) -> bool {
        self.next_token();
        token_is_identifier_or_keyword(self.token()) || self.token() == SyntaxKind::GreaterThanToken
    }

    fn expression_with_type_arguments_parts(
        &self,
        expression: NodeId,
    ) -> Option<(NodeId, crate::NodeArrayId)> {
        self.arena
            .node(expression)
            .data()
            .as_expression_with_type_arguments()
            .and_then(|data| Some((data.expression?, data.type_arguments?)))
    }

    fn split_expression_with_type_arguments(
        &self,
        expression: NodeId,
    ) -> (NodeId, Option<crate::NodeArrayId>) {
        self.expression_with_type_arguments_parts(expression)
            .map(|(expression, type_arguments)| (expression, Some(type_arguments)))
            .unwrap_or((expression, None))
    }

    fn parse_parenthesized_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenParenToken, None);
        let expression = if self.token() == SyntaxKind::CloseParenToken {
            self.create_identifier_node(false, Some(&gen::Expression_expected), None)
        } else {
            self.allow_in(|parser| parser.parse_expression())
        };
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        self.finish_node_data(
            NodeData::ParenthesizedExpression(ParenthesizedExpressionData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_new_expression_stub(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::NewKeyword, None);
        if self.parse_optional(SyntaxKind::DotToken) {
            let name = self.parse_identifier_name(None);
            return self.finish_node_data(
                NodeData::MetaProperty(MetaPropertyData {
                    keyword_token: SyntaxKind::NewKeyword,
                    name: Some(name),
                }),
                pos,
            );
        }

        let expression = if self.is_start_of_left_hand_side_expression() {
            let expression_pos = self.node_pos();
            let expression = self.parse_primary_expression();
            let expression = self.parse_member_expression_rest(expression_pos, expression, false);
            Some(expression)
        } else {
            {
                let is_identifier = self.is_identifier();
                Some(self.create_identifier_node(
                    is_identifier,
                    Some(&gen::Expression_expected),
                    None,
                ))
            }
        };
        let (expression, type_arguments) = expression
            .map(|expression| self.split_expression_with_type_arguments(expression))
            .map(|(expression, type_arguments)| (Some(expression), type_arguments))
            .unwrap_or((None, None));
        // tsgo (parser.go:5818-5820): `new A?.b()` reports the optional chain
        // and parses on.
        if self.token() == SyntaxKind::QuestionDotToken {
            if let Some(expression) = expression {
                let text = self.text_of_node(expression);
                self.parse_grammar_error_at_current_token(
                    &gen::Invalid_optional_chain_from_new_expression_Did_you_mean_to_call_0,
                    &[&text],
                );
            }
        }
        let arguments = if self.token() == SyntaxKind::OpenParenToken {
            Some(self.parse_argument_list())
        } else {
            None
        };
        self.finish_node_data(
            NodeData::NewExpression(NewExpressionData {
                expression,
                question_dot_token: None,
                type_arguments,
                arguments,
            }),
            pos,
        )
    }

    fn parse_array_literal_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        let open_bracket_position = self.scanner.token_start();
        let open_bracket_parsed = self.parse_expected(SyntaxKind::OpenBracketToken, None);
        let multi_line = self.scanner.has_preceding_line_break();
        let elements = self.parse_delimited_list(
            ParsingContext::ArrayLiteralMembers,
            |parser| Some(parser.parse_argument_or_array_literal_element()),
            false,
        );
        self.parse_expected_matching_brackets(
            SyntaxKind::OpenBracketToken,
            SyntaxKind::CloseBracketToken,
            open_bracket_parsed,
            open_bracket_position,
        );
        let array = self.finish_node_data(
            NodeData::ArrayLiteralExpression(ArrayLiteralExpressionData {
                elements: Some(elements),
            }),
            pos,
        );
        self.arena
            .node_mut_preserving_kind(array)
            .set_multi_line(Some(multi_line));
        array
    }

    fn parse_object_literal_expression(&mut self) -> NodeId {
        let pos = self.node_pos();
        let open_brace_position = self.scanner.token_start();
        let open_brace_parsed = self.parse_expected(SyntaxKind::OpenBraceToken, None);
        let multi_line = self.scanner.has_preceding_line_break();
        let properties = self.parse_delimited_list(
            ParsingContext::ObjectLiteralMembers,
            |parser| Some(parser.parse_object_literal_element()),
            true,
        );
        self.parse_expected_matching_brackets(
            SyntaxKind::OpenBraceToken,
            SyntaxKind::CloseBraceToken,
            open_brace_parsed,
            open_brace_position,
        );
        let object = self.finish_node_data(
            NodeData::ObjectLiteralExpression(ObjectLiteralExpressionData {
                properties: Some(properties),
            }),
            pos,
        );
        self.arena
            .node_mut_preserving_kind(object)
            .set_multi_line(Some(multi_line));
        object
    }

    /// tsc parseArgumentExpression: an argument is parsed outside the
    /// `in`-disallowing and decorator contexts (`@dec(a[0])`,
    /// `for (x = f(a in b);;)`).
    fn parse_argument_expression(&mut self) -> NodeId {
        self.do_in_context(
            NodeFlags::NONE,
            NodeFlags::from_bits(
                NodeFlags::DISALLOW_IN_CONTEXT.bits() | NodeFlags::DECORATOR_CONTEXT.bits(),
            ),
            |parser| parser.parse_argument_or_array_literal_element(),
        )
    }

    fn parse_argument_or_array_literal_element(&mut self) -> NodeId {
        if self.token() == SyntaxKind::DotDotDotToken {
            return self.parse_spread_element();
        }
        if self.token() == SyntaxKind::CommaToken {
            let pos = self.node_pos();
            return self
                .finish_node_data(NodeData::OmittedExpression(OmittedExpressionData {}), pos);
        }
        self.parse_assignment_expression_or_higher(true)
    }

    fn parse_spread_element(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::DotDotDotToken, None);
        let expression = self.parse_assignment_expression_or_higher(true);
        self.finish_node_data(
            NodeData::SpreadElement(SpreadElementData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    fn parse_object_literal_element(&mut self) -> NodeId {
        let pos = self.node_pos();
        if self.parse_optional(SyntaxKind::DotDotDotToken) {
            let expression = self.parse_assignment_expression_or_higher(true);
            return self.finish_node_data(
                NodeData::SpreadAssignment(SpreadAssignmentData {
                    expression: Some(expression),
                }),
                pos,
            );
        }

        let modifiers = self.parse_modifiers(true, false, false);
        if self.parse_contextual_modifier(SyntaxKind::GetKeyword) {
            return self.parse_accessor_declaration(pos, modifiers, SyntaxKind::GetAccessor, false);
        }
        if self.parse_contextual_modifier(SyntaxKind::SetKeyword) {
            return self.parse_accessor_declaration(pos, modifiers, SyntaxKind::SetAccessor, false);
        }

        let asterisk_token = self.parse_optional_token(SyntaxKind::AsteriskToken);
        let token_is_identifier = self.is_identifier();
        let name = self.parse_property_name();
        let question_token = self.parse_optional_token(SyntaxKind::QuestionToken);
        let exclamation_token = self.parse_optional_token(SyntaxKind::ExclamationToken);

        if asterisk_token.is_some()
            || matches!(
                self.token(),
                SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
            )
        {
            return self.parse_method_declaration(
                pos,
                modifiers,
                asterisk_token,
                name,
                question_token,
                exclamation_token,
                None,
            );
        }

        if token_is_identifier && self.token() != SyntaxKind::ColonToken {
            let equals_token = self.parse_optional_token(SyntaxKind::EqualsToken);
            let object_assignment_initializer = if equals_token.is_some() {
                Some(self.allow_in(|parser| parser.parse_assignment_expression_or_higher(true)))
            } else {
                None
            };
            return self.finish_node_data(
                NodeData::ShorthandPropertyAssignment(ShorthandPropertyAssignmentData {
                    modifiers,
                    name: Some(name),
                    question_token,
                    exclamation_token,
                    equals_token,
                    object_assignment_initializer,
                }),
                pos,
            );
        }

        self.parse_expected(SyntaxKind::ColonToken, None);
        let initializer =
            self.allow_in(|parser| parser.parse_assignment_expression_or_higher(true));
        self.finish_node_data(
            NodeData::PropertyAssignment(PropertyAssignmentData {
                modifiers,
                name: Some(name),
                question_token,
                exclamation_token,
                initializer: Some(initializer),
            }),
            pos,
        )
    }

    fn parse_property_name(&mut self) -> NodeId {
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let name = match self.token() {
            SyntaxKind::OpenBracketToken => self.parse_computed_property_name(),
            SyntaxKind::StringLiteral => self.parse_string_literal(),
            SyntaxKind::NumericLiteral => self.parse_numeric_literal(),
            SyntaxKind::BigIntLiteral => self.parse_big_int_literal(),
            SyntaxKind::PrivateIdentifier => self.parse_private_identifier(),
            _ => self.parse_identifier_name(None),
        };
        self.statement_has_await_identifier = saved_has_await_identifier;
        name
    }

    fn parse_computed_property_name(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenBracketToken, None);
        let expression = self.allow_in(|parser| parser.parse_expression());
        self.parse_expected(SyntaxKind::CloseBracketToken, None);
        self.finish_node_data(
            NodeData::ComputedPropertyName(ComputedPropertyNameData {
                expression: Some(expression),
            }),
            pos,
        )
    }

    /// tsc parseMethodDeclaration (its 8-arg shape is kept verbatim).
    #[allow(clippy::too_many_arguments)]
    fn parse_method_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
        asterisk_token: Option<NodeId>,
        name: NodeId,
        question_token: Option<NodeId>,
        exclamation_token: Option<NodeId>,
        diagnostic_message: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        let is_generator = asterisk_token.is_some();
        let is_async = self.modifiers_contain(modifiers, SyntaxKind::AsyncKeyword);
        let type_parameters = self.parse_type_parameters();
        let parameters = self.parse_parameters(is_generator, is_async);
        let r#type = self.parse_return_type(SyntaxKind::ColonToken, false);
        let body = self.parse_function_block_or_semicolon(
            is_generator,
            is_async,
            false,
            diagnostic_message,
        );
        self.finish_node_data(
            NodeData::MethodDeclaration(MethodDeclarationData {
                modifiers,
                asterisk_token,
                name: Some(name),
                question_token,
                exclamation_token,
                r#type,
                type_parameters,
                parameters: Some(parameters),
                body,
            }),
            pos,
        )
    }

    /// Whether `modifiers` holds a modifier of `kind` (a modifier keyword):
    /// the array's modifier flags tell.
    fn modifiers_contain(&self, modifiers: Option<crate::NodeArrayId>, kind: SyntaxKind) -> bool {
        let flag = crate::utilities::modifier_to_flag(kind);
        debug_assert!(!flag.is_empty());
        modifiers.is_some_and(|list| self.arena.node_array(list).modifier_flags.intersects(flag))
    }

    /// Count the export twins of `names` declared names for the arena's
    /// symbol bound. The binder gives a module member a local symbol and an
    /// export symbol (declareModuleMember) when the declaration is exported
    /// or its container is an export context, which only an ambient
    /// declaration's container can be; one more than the declaration kind's
    /// weight.
    fn count_export_twins(&mut self, modifiers: Option<crate::NodeArrayId>, names: u32) {
        if self.may_bind_export_twins(modifiers) {
            self.arena.add_symbol_bound(names);
        }
    }

    fn may_bind_export_twins(&self, modifiers: Option<crate::NodeArrayId>) -> bool {
        self.context_flags.intersects(NodeFlags::AMBIENT)
            || self.modifiers_contain(modifiers, SyntaxKind::ExportKeyword)
    }

    /// The names `name` declares: itself, or each name of a binding
    /// pattern's elements (an exported destructuring declares each as a
    /// module member).
    fn declared_names(&self, name: NodeId) -> u32 {
        let elements = match self.arena.node(name).data() {
            NodeData::ObjectBindingPattern(data) => data.elements,
            NodeData::ArrayBindingPattern(data) => data.elements,
            _ => return 1,
        };
        elements.map_or(0, |elements| {
            self.arena
                .node_array(elements)
                .nodes
                .iter()
                .map(|&element| match self.arena.node(element).data() {
                    NodeData::BindingElement(data) => {
                        data.name.map_or(0, |name| self.declared_names(name))
                    }
                    _ => 0,
                })
                .sum()
        })
    }

    /// Whether `left` is a property or element access on an entity name
    /// (`f.a`, `f.a.b`, `f[k]`): the binder takes an assignment to it as a
    /// Property assignment declaration, which declares an expando member when
    /// `f` names a function (the binder's `get_assignment_declaration_kind`).
    fn is_entity_member_access(&self, left: NodeId) -> bool {
        let expression = match self.arena.node(left).kind {
            SyntaxKind::PropertyAccessExpression => match self.arena.node(left).data() {
                NodeData::PropertyAccessExpression(data)
                    if data.name.is_some_and(|name| {
                        self.arena.node(name).kind == SyntaxKind::Identifier
                    }) =>
                {
                    data.expression
                }
                _ => return false,
            },
            SyntaxKind::ElementAccessExpression => match self.arena.node(left).data() {
                NodeData::ElementAccessExpression(data) => data.expression,
                _ => return false,
            },
            _ => return false,
        };
        expression.is_some_and(|expression| self.is_entity_name_expression(expression))
    }

    /// An identifier or a dotted identifier chain.
    fn is_entity_name_expression(&self, node: NodeId) -> bool {
        match self.arena.node(node).kind {
            SyntaxKind::Identifier => true,
            SyntaxKind::PropertyAccessExpression => match self.arena.node(node).data() {
                NodeData::PropertyAccessExpression(data) => {
                    data.name
                        .is_some_and(|name| self.arena.node(name).kind == SyntaxKind::Identifier)
                        && data
                            .expression
                            .is_some_and(|expression| self.is_entity_name_expression(expression))
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn is_parameter_name_start(&self) -> bool {
        self.is_binding_identifier()
            || matches!(
                self.token(),
                SyntaxKind::OpenBracketToken | SyntaxKind::OpenBraceToken
            )
    }

    fn parse_parameter(&mut self, in_outer_await_context: bool) -> NodeId {
        self.parse_parameter_worker(in_outer_await_context, true)
            .expect("allow_ambiguity parameter always yields")
    }

    fn parse_parameter_for_speculation(&mut self, in_outer_await_context: bool) -> Option<NodeId> {
        self.parse_parameter_worker(in_outer_await_context, false)
    }

    fn parse_parameter_worker(
        &mut self,
        in_outer_await_context: bool,
        allow_ambiguity: bool,
    ) -> Option<NodeId> {
        let pos = self.node_pos();
        // Modifier parsing runs in the enclosing function's await context.
        let modifiers = if in_outer_await_context {
            self.do_in_context(NodeFlags::AWAIT_CONTEXT, NodeFlags::NONE, |parser| {
                parser.parse_modifiers(true, false, false)
            })
        } else {
            self.do_in_context(NodeFlags::NONE, NodeFlags::AWAIT_CONTEXT, |parser| {
                parser.parse_modifiers(true, false, false)
            })
        };
        // A parameter property also declares a member of its class.
        if modifiers.is_some_and(|list| {
            self.arena
                .node_array(list)
                .modifier_flags
                .intersects(tsc_types::ModifierFlags::PARAMETER_PROPERTY_MODIFIER)
        }) {
            self.arena.add_symbol_bound(1);
        }

        if self.token() == SyntaxKind::ThisKeyword {
            let name = self.parse_identifier();
            let r#type = self.parse_type_annotation();
            if let Some(list) = modifiers {
                if let Some(&modifier) = self.arena.node_array(list).nodes.first() {
                    let node = self.arena.node(modifier);
                    let (start, length) = (node.pos as usize, (node.end - node.pos) as usize);
                    self.parse_error_at_position(
                        start,
                        length,
                        &gen::Neither_decorators_nor_modifiers_may_be_applied_to_this_parameters,
                        &[],
                    );
                }
            }
            return Some(self.finish_node_data(
                NodeData::Parameter(ParameterData {
                    modifiers,
                    dot_dot_dot_token: None,
                    name: Some(name),
                    question_token: None,
                    r#type,
                    initializer: None,
                }),
                pos,
            ));
        }

        let dot_dot_dot_token = self.parse_optional_token(SyntaxKind::DotDotDotToken);
        if !allow_ambiguity && !self.is_parameter_name_start() {
            return None;
        }
        let name = self.parse_name_of_parameter(modifiers.is_some());
        let question_token = self.parse_optional_token(SyntaxKind::QuestionToken);
        let r#type = self.parse_type_annotation();
        let initializer = self.parse_initializer();
        Some(self.finish_node_data(
            NodeData::Parameter(ParameterData {
                modifiers,
                dot_dot_dot_token,
                name: Some(name),
                question_token,
                r#type,
                initializer,
            }),
            pos,
        ))
    }

    fn parse_name_of_parameter(&mut self, has_modifiers: bool) -> NodeId {
        let name = self.parse_identifier_or_pattern(Some(
            &gen::Private_identifiers_cannot_be_used_as_parameters,
        ));
        let name_node = self.arena.node(name);
        if name_node.pos == name_node.end && !has_modifiers && self.is_modifier_kind(self.token()) {
            // A modifier alone ("void foo(private)") would loop forever;
            // consume it so the list makes progress (tsc parseNameOfParameter).
            self.record_token_skip(ParseTokenSkipSite::ParameterModifier);
            self.next_token();
        }
        name
    }

    fn parse_parameters_worker(
        &mut self,
        yield_context: bool,
        await_context: bool,
        allow_ambiguity: bool,
    ) -> Option<crate::NodeArrayId> {
        let saved_yield_context = self.in_yield_context();
        let saved_await_context = self.in_await_context();
        self.set_yield_context(yield_context);
        self.set_await_context(await_context);
        let parameters = self.parse_delimited_list_worker(
            ParsingContext::Parameters,
            |parser| {
                if allow_ambiguity {
                    Some(parser.parse_parameter(saved_await_context))
                } else {
                    parser.parse_parameter_for_speculation(saved_await_context)
                }
            },
            false,
        );
        self.set_yield_context(saved_yield_context);
        self.set_await_context(saved_await_context);
        parameters
    }

    fn parse_parameters(&mut self, yield_context: bool, await_context: bool) -> crate::NodeArrayId {
        if !self.parse_expected(SyntaxKind::OpenParenToken, None) {
            // tsc createMissingList
            return self.arena.missing_array(self.node_pos());
        }
        let parameters = self
            .parse_parameters_worker(yield_context, await_context, true)
            .expect("allow_ambiguity parameter list always yields");
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        parameters
    }

    fn parse_return_type(&mut self, return_token: SyntaxKind, is_type: bool) -> Option<NodeId> {
        if self.should_parse_return_type(return_token, is_type) {
            Some(self.allow_conditional_types_and(|parser| parser.parse_type_or_type_predicate()))
        } else {
            None
        }
    }

    fn should_parse_return_type(&mut self, return_token: SyntaxKind, is_type: bool) -> bool {
        if return_token == SyntaxKind::EqualsGreaterThanToken {
            self.parse_expected(return_token, None);
            true
        } else if self.parse_optional(SyntaxKind::ColonToken) {
            true
        } else if is_type && self.token() == SyntaxKind::EqualsGreaterThanToken {
            self.parse_error_at_current_token(
                &gen::_0_expected,
                &[&token_to_string(SyntaxKind::ColonToken)],
            );
            self.record_token_skip(ParseTokenSkipSite::TypePredicateArrow);
            self.next_token();
            true
        } else {
            false
        }
    }

    fn parse_function_block(
        &mut self,
        is_generator: bool,
        is_async: bool,
        ignore_missing_open_brace: bool,
        diagnostic_message: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        let (set, clear) = context_flags_for_function_body(is_generator, is_async);
        let saved_has_await_identifier = self.statement_has_await_identifier;
        let save_decorator_context = self.in_decorator_context();
        if save_decorator_context {
            self.set_decorator_context(false);
        }
        let block = self.do_in_context(set, clear, |parser| {
            parser.parse_block(ignore_missing_open_brace, diagnostic_message)
        });
        if save_decorator_context {
            self.set_decorator_context(true);
        }
        self.statement_has_await_identifier = saved_has_await_identifier;
        block
    }

    /// tsc parseFunctionExpression.
    fn parse_function_expression(&mut self) -> NodeId {
        let saved_decorator_context = self.in_decorator_context();
        self.set_decorator_context(false);
        let pos = self.node_pos();
        let modifiers = self.parse_modifiers(false, false, false);
        self.parse_expected(SyntaxKind::FunctionKeyword, None);
        let asterisk_token = self.parse_optional_token(SyntaxKind::AsteriskToken);
        let is_generator = asterisk_token.is_some();
        let is_async = self.modifiers_contain(modifiers, SyntaxKind::AsyncKeyword);
        let name = if is_generator && is_async {
            self.do_in_context(
                NodeFlags::YIELD_CONTEXT | NodeFlags::AWAIT_CONTEXT,
                NodeFlags::NONE,
                |parser| parser.parse_optional_binding_identifier(),
            )
        } else if is_generator {
            self.do_in_context(NodeFlags::YIELD_CONTEXT, NodeFlags::NONE, |parser| {
                parser.parse_optional_binding_identifier()
            })
        } else if is_async {
            self.do_in_context(NodeFlags::AWAIT_CONTEXT, NodeFlags::NONE, |parser| {
                parser.parse_optional_binding_identifier()
            })
        } else {
            self.parse_optional_binding_identifier()
        };
        let type_parameters = self.parse_type_parameters();
        let parameters = self.parse_parameters(is_generator, is_async);
        let r#type = self.parse_return_type(SyntaxKind::ColonToken, false);
        let body = Some(self.parse_function_block(is_generator, is_async, false, None));
        self.set_decorator_context(saved_decorator_context);
        self.finish_node_data(
            NodeData::FunctionExpression(FunctionExpressionData {
                modifiers,
                asterisk_token,
                name,
                r#type,
                type_parameters,
                parameters: Some(parameters),
                body,
            }),
            pos,
        )
    }

    /// tsc parseOptionalBindingIdentifier.
    fn parse_optional_binding_identifier(&mut self) -> Option<NodeId> {
        if self.is_binding_identifier() {
            Some(self.parse_binding_identifier())
        } else {
            None
        }
    }

    fn parse_template_expression(&mut self, is_tagged_template: bool) -> NodeId {
        let pos = self.node_pos();
        let head = self.parse_template_head(is_tagged_template);
        let spans_pos = self.node_pos();
        let mark = self.start_node_list();
        loop {
            let span = self.parse_template_span(is_tagged_template);
            let literal = self
                .arena
                .node(span)
                .data()
                .as_template_span()
                .and_then(|data| data.literal)
                .map(|literal| self.arena.node(literal).kind);
            self.node_stack.push(span);
            if literal != Some(SyntaxKind::TemplateMiddle) {
                break;
            }
        }
        let template_spans = self.finish_node_list(
            mark,
            spans_pos,
            self.node_pos(),
            false,
            crate::NodeArrayRole::Children,
        );
        self.finish_node_data(
            NodeData::TemplateExpression(TemplateExpressionData {
                head: Some(head),
                template_spans: Some(template_spans),
            }),
            pos,
        )
    }

    fn parse_template_span(&mut self, is_tagged_template: bool) -> NodeId {
        let pos = self.node_pos();
        let expression = self.allow_in(|parser| parser.parse_expression());
        let literal = self.parse_literal_of_template_span(is_tagged_template);
        self.finish_node_data(
            NodeData::TemplateSpan(TemplateSpanData {
                expression: Some(expression),
                literal: Some(literal),
            }),
            pos,
        )
    }

    fn parse_literal_of_template_span(&mut self, is_tagged_template: bool) -> NodeId {
        if self.token() == SyntaxKind::CloseBraceToken {
            self.scanner.re_scan_template_token(is_tagged_template);
            self.drain_scanner_errors();
            self.parse_template_middle_or_tail()
        } else {
            self.create_missing_node(
                SyntaxKind::TemplateTail,
                false,
                Some(&gen::_0_expected),
                &[&"}"],
            )
        }
    }

    /// tsc parseTemplateHead: an untagged template with invalid parts
    /// re-scans WITH error reporting (the initial backtick scan is silent).
    fn parse_template_head(&mut self, is_tagged_template: bool) -> NodeId {
        if !is_tagged_template && self.scanner.token_flags_are_invalid() {
            self.re_scan_template_token(false);
        }
        self.parse_template_fragment(SyntaxKind::TemplateHead)
    }

    /// tsc parser-side reScanTemplateToken.
    fn re_scan_template_token(&mut self, is_tagged_template: bool) -> SyntaxKind {
        let token = self.scanner.re_scan_template_token(is_tagged_template);
        self.drain_scanner_errors();
        token
    }

    fn parse_template_middle_or_tail(&mut self) -> NodeId {
        match self.token() {
            SyntaxKind::TemplateMiddle => self.parse_template_fragment(SyntaxKind::TemplateMiddle),
            SyntaxKind::TemplateTail => self.parse_template_fragment(SyntaxKind::TemplateTail),
            _ => self.create_missing_node(
                SyntaxKind::TemplateTail,
                false,
                Some(&gen::_0_expected),
                &[&"}"],
            ),
        }
    }

    fn push_token_value(&mut self) -> crate::TextId {
        match self.scanner.token_value_source() {
            Some(text) => self.arena.push_text_str(text),
            None => self.arena.push_text(self.scanner.token_value().as_bytes()),
        }
    }

    fn parse_template_fragment(&mut self, kind: SyntaxKind) -> NodeId {
        let pos = self.node_pos();
        let end = self.scanner.pos();
        // tsc parseTemplateHead/MiddleOrTail read the token value
        // directly: the empty cooked text of `${x}`-style fragments is
        // legitimate (current_token_text's missing-token fallback would
        // turn it into the token NAME).
        let text = self.push_token_value();
        let raw_text = self.template_literal_raw_text(kind);
        let raw_text = Some(self.arena.push_text_str(&raw_text));
        let data = match kind {
            SyntaxKind::TemplateHead => NodeData::TemplateHead(TemplateHeadData { text, raw_text }),
            SyntaxKind::TemplateMiddle => {
                NodeData::TemplateMiddle(TemplateMiddleData { text, raw_text })
            }
            SyntaxKind::TemplateTail => NodeData::TemplateTail(TemplateTailData { text, raw_text }),
            _ => unreachable!("template fragment kind"),
        };
        let id = self.arena.alloc_node(data, pos, end, NodeFlags::NONE);
        self.arena
            .node_mut_preserving_kind(id)
            .set_template_flags(self.scanner.template_literal_flags());
        self.next_token();
        self.finish_node_at(id, pos, end)
    }

    fn parse_string_literal(&mut self) -> NodeId {
        let pos = self.node_pos();
        let end = self.scanner.pos();
        // Like parse_template_fragment: the empty cooked text of `""`
        // is legitimate — current_token_text's missing-token fallback
        // would turn it into the token NAME.
        let text = self.push_token_value();
        let has_extended_unicode_escape = self.scanner.has_extended_unicode_escape();
        let id = self.arena.alloc_node(
            NodeData::StringLiteral(StringLiteralData { text }),
            pos,
            end,
            NodeFlags::NONE,
        );
        self.arena
            .node_mut_preserving_kind(id)
            .set_has_extended_unicode_escape(Some(has_extended_unicode_escape));
        self.next_token();
        self.finish_node_at(id, pos, end)
    }

    fn parse_numeric_literal(&mut self) -> NodeId {
        let pos = self.node_pos();
        let end = self.scanner.pos();
        let text = self.current_token_text();
        let text = self.arena.push_text_str(&text);
        let numeric_literal_flags = self.scanner.numeric_literal_flags();
        let id = self.arena.alloc_node(
            NodeData::NumericLiteral(NumericLiteralData { text }),
            pos,
            end,
            NodeFlags::NONE,
        );
        self.arena
            .node_mut_preserving_kind(id)
            .set_numeric_literal_flags(numeric_literal_flags);
        self.next_token();
        self.finish_node_at(id, pos, end)
    }

    fn parse_big_int_literal(&mut self) -> NodeId {
        let pos = self.node_pos();
        let end = self.scanner.pos();
        let text = self.current_token_text();
        let text = self.arena.push_text_str(&text);
        let id = self.arena.alloc_node(
            NodeData::BigIntLiteral(BigIntLiteralData { text }),
            pos,
            end,
            NodeFlags::NONE,
        );
        self.next_token();
        self.finish_node_at(id, pos, end)
    }

    fn parse_regular_expression_literal(&mut self) -> NodeId {
        let pos = self.node_pos();
        let end = self.scanner.pos();
        let text = self.current_token_text();
        let text = self.arena.push_text_str(&text);
        let is_unterminated = self.scanner.is_unterminated().then_some(true);
        let id = self.arena.alloc_node(
            NodeData::RegularExpressionLiteral(RegularExpressionLiteralData { text }),
            pos,
            end,
            NodeFlags::NONE,
        );
        self.arena
            .node_mut_preserving_kind(id)
            .set_is_unterminated(is_unterminated);
        self.next_token();
        self.finish_node_at(id, pos, end)
    }

    fn parse_no_substitution_template_literal(&mut self) -> NodeId {
        let pos = self.node_pos();
        let end = self.scanner.pos();
        // Empty cooked text (``) is legitimate — see parse_template_fragment.
        let text = self.push_token_value();
        let raw_text = self.template_literal_raw_text(SyntaxKind::NoSubstitutionTemplateLiteral);
        let raw_text = self.arena.push_text_str(&raw_text);
        let id = self.arena.alloc_node(
            NodeData::NoSubstitutionTemplateLiteral(NoSubstitutionTemplateLiteralData {
                text,
                raw_text: Some(raw_text),
            }),
            pos,
            end,
            NodeFlags::NONE,
        );
        self.arena
            .node_mut_preserving_kind(id)
            .set_template_flags(self.scanner.template_literal_flags());
        self.next_token();
        self.finish_node_at(id, pos, end)
    }

    /// tsc getTemplateLiteralRawText (_tsc.js 30644): the source text of
    /// the token minus its delimiters — the leading `` ` `` (head, no-sub)
    /// or `}` (middle, tail), and the trailing `` ` `` (last fragment) or
    /// `${` (head, middle); an unterminated token keeps its tail. Must be
    /// read BEFORE next_token. Byte slicing is safe: every delimiter is
    /// ASCII. Unlike the cooked `text`, escapes and CRLF stay raw.
    fn template_literal_raw_text(&self, kind: SyntaxKind) -> String {
        let is_last =
            kind == SyntaxKind::NoSubstitutionTemplateLiteral || kind == SyntaxKind::TemplateTail;
        let token_text = self.scanner.token_text();
        let strip_end = if self.scanner.is_unterminated() {
            0
        } else if is_last {
            1
        } else {
            2
        };
        token_text[1..token_text.len() - strip_end].to_owned()
    }

    fn parse_type_annotation(&mut self) -> Option<NodeId> {
        if self.parse_optional(SyntaxKind::ColonToken) {
            Some(self.parse_type())
        } else {
            None
        }
    }

    /// tsc parseBracketedList.
    fn parse_bracketed_list(
        &mut self,
        context: ParsingContext,
        parse_element: impl FnMut(&mut Self) -> Option<NodeId>,
        open: SyntaxKind,
        close: SyntaxKind,
    ) -> crate::NodeArrayId {
        if self.parse_expected(open, None) {
            let result = self.parse_delimited_list(context, parse_element, false);
            self.parse_expected(close, None);
            result
        } else {
            self.arena.missing_array(self.node_pos())
        }
    }

    /// Kind-only nodes (ThisType, JSDoc sentinel types) carry no data.
    fn finish_kind_only_node(&mut self, kind: SyntaxKind, pos: usize) -> NodeId {
        let id = self
            .arena
            .alloc_token(kind, pos, self.scanner.full_start_pos(), NodeFlags::NONE);
        self.finish_node(id, pos)
    }

    fn parse_template_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        let head = self.parse_template_head(false);
        let spans_pos = self.node_pos();
        let mark = self.start_node_list();
        loop {
            let span = self.parse_template_type_span();
            let literal_kind = match &self.arena.node(span).data() {
                NodeData::TemplateLiteralTypeSpan(data) => {
                    data.literal.map(|literal| self.arena.node(literal).kind)
                }
                _ => None,
            };
            self.node_stack.push(span);
            if literal_kind != Some(SyntaxKind::TemplateMiddle) {
                break;
            }
        }
        let template_spans = self.finish_node_list(
            mark,
            spans_pos,
            self.node_pos(),
            false,
            crate::NodeArrayRole::Children,
        );
        self.finish_node_data(
            NodeData::TemplateLiteralType(TemplateLiteralTypeData {
                head: Some(head),
                template_spans: Some(template_spans),
            }),
            pos,
        )
    }

    fn parse_template_type_span(&mut self) -> NodeId {
        let pos = self.node_pos();
        let r#type = self.parse_type();
        let literal = self.parse_literal_of_template_span(false);
        self.finish_node_data(
            NodeData::TemplateLiteralTypeSpan(TemplateLiteralTypeSpanData {
                r#type: Some(r#type),
                literal: Some(literal),
            }),
            pos,
        )
    }

    fn parse_type_arguments_of_type_reference(&mut self) -> Option<crate::NodeArrayId> {
        if !self.scanner.has_preceding_line_break()
            && self.scanner.re_scan_less_than_token() == SyntaxKind::LessThanToken
        {
            Some(self.parse_bracketed_list(
                ParsingContext::TypeArguments,
                |parser| Some(parser.parse_type()),
                SyntaxKind::LessThanToken,
                SyntaxKind::GreaterThanToken,
            ))
        } else {
            None
        }
    }

    /// tsc tryParseTypeArguments (not speculative: `<` commits the list).
    fn try_parse_type_arguments(&mut self) -> Option<crate::NodeArrayId> {
        if self.token() == SyntaxKind::LessThanToken {
            Some(self.parse_bracketed_list(
                ParsingContext::TypeArguments,
                |parser| Some(parser.parse_type()),
                SyntaxKind::LessThanToken,
                SyntaxKind::GreaterThanToken,
            ))
        } else {
            None
        }
    }

    fn parse_type_reference(&mut self) -> NodeId {
        let pos = self.node_pos();
        let type_name = self.parse_entity_name_of_type_reference();
        let type_arguments = self.parse_type_arguments_of_type_reference();
        self.finish_node_data(
            NodeData::TypeReference(TypeReferenceData {
                type_name: Some(type_name),
                type_arguments,
            }),
            pos,
        )
    }

    fn type_has_arrow_function_blocking_parse_error(&self, id: NodeId) -> bool {
        let node = self.arena.node(id);
        match &node.data() {
            NodeData::TypeReference(data) => data
                .type_name
                .is_none_or(|type_name| !self.node_is_present(type_name)),
            NodeData::FunctionType(FunctionTypeData {
                parameters, r#type, ..
            })
            | NodeData::ConstructorType(ConstructorTypeData {
                parameters, r#type, ..
            }) => {
                parameters.is_some_and(|list| self.arena.node_array(list).is_missing_list)
                    || r#type.is_some_and(|t| self.type_has_arrow_function_blocking_parse_error(t))
            }
            NodeData::ParenthesizedType(data) => data
                .r#type
                .is_some_and(|t| self.type_has_arrow_function_blocking_parse_error(t)),
            _ => false,
        }
    }

    fn parse_this_type_predicate(&mut self, lhs: NodeId) -> NodeId {
        self.next_token();
        let pos = self.arena.node(lhs).pos as usize;
        let r#type = self.parse_type();
        self.finish_node_data(
            NodeData::TypePredicate(TypePredicateData {
                asserts_modifier: None,
                parameter_name: Some(lhs),
                r#type: Some(r#type),
            }),
            pos,
        )
    }

    fn parse_this_type_node(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        self.finish_kind_only_node(SyntaxKind::ThisType, pos)
    }

    fn parse_jsdoc_all_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        self.finish_node_data(
            NodeData::JSDocAllType(crate::nodes::JSDocAllTypeData {}),
            pos,
        )
    }

    /// tsgo parseJSDocNonNullableType (parser.go:2898-2902): a prefix `!`
    /// applies to a type operator or higher.
    fn parse_jsdoc_non_nullable_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        let r#type = self.parse_type_operator_or_higher();
        self.finish_node_data(
            NodeData::JSDocNonNullableType(JSDocNonNullableTypeData {
                r#type: Some(r#type),
                postfix: false,
            }),
            pos,
        )
    }

    /// tsgo parseJSDocNullableType (parser.go:2904-2909): a prefix `?`
    /// always heads a nullable type of a type operator or higher; tsgo has no
    /// JSDoc unknown type, so a lone `?` expects a type.
    fn parse_jsdoc_nullable_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.next_token();
        let r#type = self.parse_type_operator_or_higher();
        self.finish_node_data(
            NodeData::JSDocNullableType(JSDocNullableTypeData {
                r#type: Some(r#type),
                postfix: false,
            }),
            pos,
        )
    }

    /// tsgo parseJSDocType (parser.go:2911-2926). This is shared by ordinary
    /// type parsing and the attached JSDoc parser; the scanner mode skips one
    /// leading `*` on continuation lines while the ordinary type grammar is
    /// active. There is no `module:` namepath.
    fn parse_jsdoc_type(&mut self) -> NodeId {
        self.scanner.set_skip_jsdoc_leading_asterisks(true);
        let pos = self.node_pos();
        let has_dot_dot_dot = self.parse_optional(SyntaxKind::DotDotDotToken);
        let mut r#type = self.parse_type_or_type_predicate();
        self.scanner.set_skip_jsdoc_leading_asterisks(false);
        if has_dot_dot_dot {
            r#type = self.finish_node_data(
                NodeData::JSDocVariadicType(JSDocVariadicTypeData {
                    r#type: Some(r#type),
                }),
                pos,
            );
        }
        if self.token() == SyntaxKind::EqualsToken {
            self.next_token();
            return self.finish_node_data(
                NodeData::JSDocOptionalType(JSDocOptionalTypeData {
                    r#type: Some(r#type),
                }),
                pos,
            );
        }
        r#type
    }

    fn parse_type_query(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::TypeOfKeyword, None);
        // tsgo's parseTypeQuery allows a private name (parser.go:3164-3174).
        let expr_name = self.parse_entity_name(true, true, None);
        let type_arguments = if !self.scanner.has_preceding_line_break() {
            self.try_parse_type_arguments()
        } else {
            None
        };
        self.finish_node_data(
            NodeData::TypeQuery(TypeQueryData {
                expr_name: Some(expr_name),
                type_arguments,
            }),
            pos,
        )
    }

    fn parse_type_parameter(&mut self) -> NodeId {
        let pos = self.node_pos();
        let modifiers = self.parse_modifiers(false, true, false);
        let name = self.parse_identifier_or_missing();
        let mut constraint = None;
        let mut expression = None;
        if self.parse_optional(SyntaxKind::ExtendsKeyword) {
            // A type acts as the constraint; anything else is a bogus
            // expression kept for error reporting (tsc parseTypeParameter).
            if self.is_start_of_type(false) || !self.is_start_of_expression() {
                constraint = Some(self.parse_type());
            } else {
                expression = Some(self.parse_unary_expression_or_higher());
            }
        }
        let default_type = if self.parse_optional(SyntaxKind::EqualsToken) {
            Some(self.parse_type())
        } else {
            None
        };
        self.finish_node_data(
            NodeData::TypeParameter(TypeParameterData {
                modifiers,
                name: Some(name),
                constraint,
                r#default: default_type,
                expression,
            }),
            pos,
        )
    }

    fn parse_type_parameters(&mut self) -> Option<crate::NodeArrayId> {
        if self.token() == SyntaxKind::LessThanToken {
            Some(self.parse_bracketed_list(
                ParsingContext::TypeParameters,
                |parser| Some(parser.parse_type_parameter()),
                SyntaxKind::LessThanToken,
                SyntaxKind::GreaterThanToken,
            ))
        } else {
            None
        }
    }

    fn parse_type_member_semicolon(&mut self) {
        if self.parse_optional(SyntaxKind::CommaToken) {
            return;
        }
        self.parse_semicolon();
    }

    fn parse_signature_member(&mut self, kind: SyntaxKind) -> NodeId {
        let pos = self.node_pos();
        if kind == SyntaxKind::ConstructSignature {
            self.parse_expected(SyntaxKind::NewKeyword, None);
        }
        let type_parameters = self.parse_type_parameters();
        let parameters = self.parse_parameters(false, false);
        let r#type = self.parse_return_type(SyntaxKind::ColonToken, true);
        self.parse_type_member_semicolon();
        let data = if kind == SyntaxKind::CallSignature {
            NodeData::CallSignature(CallSignatureData {
                r#type,
                type_parameters,
                parameters: Some(parameters),
            })
        } else {
            NodeData::ConstructSignature(ConstructSignatureData {
                r#type,
                type_parameters,
                parameters: Some(parameters),
            })
        };
        self.finish_node_data(data, pos)
    }

    fn is_index_signature(&mut self) -> bool {
        self.token() == SyntaxKind::OpenBracketToken
            && self.look_ahead(|parser| parser.is_unambiguously_index_signature())
    }

    fn is_unambiguously_index_signature(&mut self) -> bool {
        self.next_token();
        if matches!(
            self.token(),
            SyntaxKind::DotDotDotToken | SyntaxKind::CloseBracketToken
        ) {
            return true;
        }
        if self.is_modifier_kind(self.token()) {
            self.next_token();
            if self.is_identifier() {
                return true;
            }
        } else if !self.is_identifier() {
            return false;
        } else {
            self.next_token();
        }
        if matches!(
            self.token(),
            SyntaxKind::ColonToken | SyntaxKind::CommaToken
        ) {
            return true;
        }
        if self.token() != SyntaxKind::QuestionToken {
            return false;
        }
        self.next_token();
        matches!(
            self.token(),
            SyntaxKind::ColonToken | SyntaxKind::CommaToken | SyntaxKind::CloseBracketToken
        )
    }

    fn parse_index_signature_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let parameters = self.parse_bracketed_list(
            ParsingContext::Parameters,
            |parser| Some(parser.parse_parameter(false)),
            SyntaxKind::OpenBracketToken,
            SyntaxKind::CloseBracketToken,
        );
        let r#type = self.parse_type_annotation();
        self.parse_type_member_semicolon();
        self.finish_node_data(
            NodeData::IndexSignature(IndexSignatureData {
                modifiers,
                r#type,
                type_parameters: None,
                parameters: Some(parameters),
            }),
            pos,
        )
    }

    fn parse_property_or_method_signature(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
    ) -> NodeId {
        let name = self.parse_property_name();
        let question_token = self.parse_optional_token(SyntaxKind::QuestionToken);
        let data = if matches!(
            self.token(),
            SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
        ) {
            let type_parameters = self.parse_type_parameters();
            let parameters = self.parse_parameters(false, false);
            let r#type = self.parse_return_type(SyntaxKind::ColonToken, true);
            NodeData::MethodSignature(MethodSignatureData {
                modifiers,
                name: Some(name),
                question_token,
                r#type,
                type_parameters,
                parameters: Some(parameters),
            })
        } else {
            let r#type = self.parse_type_annotation();
            // An initializer is a grammar error the checker reports; the
            // parser still consumes it (tsc parsePropertyOrMethodSignature).
            let initializer = if self.token() == SyntaxKind::EqualsToken {
                self.parse_initializer()
            } else {
                None
            };
            NodeData::PropertySignature(PropertySignatureData {
                modifiers,
                name: Some(name),
                question_token,
                r#type,
                initializer,
            })
        };
        self.parse_type_member_semicolon();
        self.finish_node_data(data, pos)
    }

    fn parse_type_member(&mut self) -> NodeId {
        if matches!(
            self.token(),
            SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
        ) {
            return self.parse_signature_member(SyntaxKind::CallSignature);
        }
        if self.token() == SyntaxKind::NewKeyword
            && self.look_ahead(|parser| parser.next_token_is_open_paren_or_less_than())
        {
            return self.parse_signature_member(SyntaxKind::ConstructSignature);
        }
        let pos = self.node_pos();
        let modifiers = self.parse_modifiers(false, false, false);
        if self.parse_contextual_modifier(SyntaxKind::GetKeyword) {
            return self.parse_accessor_declaration(pos, modifiers, SyntaxKind::GetAccessor, true);
        }
        if self.parse_contextual_modifier(SyntaxKind::SetKeyword) {
            return self.parse_accessor_declaration(pos, modifiers, SyntaxKind::SetAccessor, true);
        }
        if self.is_index_signature() {
            return self.parse_index_signature_declaration(pos, modifiers);
        }
        self.parse_property_or_method_signature(pos, modifiers)
    }

    fn next_token_is_open_paren_or_less_than(&mut self) -> bool {
        matches!(
            self.next_token(),
            SyntaxKind::OpenParenToken | SyntaxKind::LessThanToken
        )
    }

    /// tsc parseAccessorDeclaration; `in_type_member` mirrors
    /// SignatureFlags.Type (no body expected, type-member semicolons).
    fn parse_accessor_declaration(
        &mut self,
        pos: usize,
        modifiers: Option<crate::NodeArrayId>,
        kind: SyntaxKind,
        in_type_member: bool,
    ) -> NodeId {
        let name = self.parse_property_name();
        let type_parameters = self.parse_type_parameters();
        let parameters = self.parse_parameters(false, false);
        let r#type = self.parse_return_type(SyntaxKind::ColonToken, false);
        let body = self.parse_function_block_or_semicolon(false, false, in_type_member, None);
        let data = if kind == SyntaxKind::GetAccessor {
            NodeData::GetAccessor(GetAccessorData {
                modifiers,
                name: Some(name),
                r#type,
                type_parameters,
                parameters: Some(parameters),
                body,
            })
        } else {
            NodeData::SetAccessor(SetAccessorData {
                modifiers,
                name: Some(name),
                r#type,
                type_parameters,
                parameters: Some(parameters),
                body,
            })
        };
        self.finish_node_data(data, pos)
    }

    /// tsc parseFunctionBlockOrSemicolon.
    fn parse_function_block_or_semicolon(
        &mut self,
        is_generator: bool,
        is_async: bool,
        in_type_member: bool,
        diagnostic_message: Option<&'static DiagnosticMessage>,
    ) -> Option<NodeId> {
        if self.token() != SyntaxKind::OpenBraceToken {
            if in_type_member {
                self.parse_type_member_semicolon();
                return None;
            }
            if self.can_parse_semicolon() {
                self.parse_semicolon();
                return None;
            }
        }
        Some(self.parse_function_block(is_generator, is_async, false, diagnostic_message))
    }

    fn parse_type_literal(&mut self) -> NodeId {
        let pos = self.node_pos();
        let members = self.parse_object_type_members();
        self.finish_node_data(
            NodeData::TypeLiteral(TypeLiteralData {
                members: Some(members),
            }),
            pos,
        )
    }

    fn parse_object_type_members(&mut self) -> crate::NodeArrayId {
        if self.parse_expected(SyntaxKind::OpenBraceToken, None) {
            let members = self.parse_list(ParsingContext::TypeMembers, |parser| {
                Some(parser.parse_type_member())
            });
            self.parse_expected(SyntaxKind::CloseBraceToken, None);
            members
        } else {
            self.arena.missing_array(self.node_pos())
        }
    }

    fn is_start_of_mapped_type(&mut self) -> bool {
        self.next_token();
        if matches!(self.token(), SyntaxKind::PlusToken | SyntaxKind::MinusToken) {
            return self.next_token() == SyntaxKind::ReadonlyKeyword;
        }
        if self.token() == SyntaxKind::ReadonlyKeyword {
            self.next_token();
        }
        self.token() == SyntaxKind::OpenBracketToken
            && self.next_token_is_identifier()
            && self.next_token() == SyntaxKind::InKeyword
    }

    fn next_token_is_identifier(&mut self) -> bool {
        self.next_token();
        self.is_identifier()
    }

    fn parse_mapped_type_parameter(&mut self) -> NodeId {
        let pos = self.node_pos();
        let name = self.parse_identifier_name(None);
        self.parse_expected(SyntaxKind::InKeyword, None);
        let r#type = self.parse_type();
        self.finish_node_data(
            NodeData::TypeParameter(TypeParameterData {
                modifiers: None,
                name: Some(name),
                constraint: Some(r#type),
                r#default: None,
                expression: None,
            }),
            pos,
        )
    }

    fn parse_mapped_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenBraceToken, None);
        let mut readonly_token = None;
        if matches!(
            self.token(),
            SyntaxKind::ReadonlyKeyword | SyntaxKind::PlusToken | SyntaxKind::MinusToken
        ) {
            let token = self.parse_token_node();
            readonly_token = Some(token);
            if self.arena.node(token).kind != SyntaxKind::ReadonlyKeyword {
                self.parse_expected(SyntaxKind::ReadonlyKeyword, None);
            }
        }
        self.parse_expected(SyntaxKind::OpenBracketToken, None);
        let type_parameter = self.parse_mapped_type_parameter();
        let name_type = if self.parse_optional(SyntaxKind::AsKeyword) {
            Some(self.parse_type())
        } else {
            None
        };
        self.parse_expected(SyntaxKind::CloseBracketToken, None);
        let mut question_token = None;
        if matches!(
            self.token(),
            SyntaxKind::QuestionToken | SyntaxKind::PlusToken | SyntaxKind::MinusToken
        ) {
            let token = self.parse_token_node();
            question_token = Some(token);
            if self.arena.node(token).kind != SyntaxKind::QuestionToken {
                self.parse_expected(SyntaxKind::QuestionToken, None);
            }
        }
        let r#type = self.parse_type_annotation();
        self.parse_semicolon();
        let members = self.parse_list(ParsingContext::TypeMembers, |parser| {
            Some(parser.parse_type_member())
        });
        self.parse_expected(SyntaxKind::CloseBraceToken, None);
        self.finish_node_data(
            NodeData::MappedType(MappedTypeData {
                readonly_token,
                type_parameter: Some(type_parameter),
                r#type,
                name_type,
                question_token,
                members: Some(members),
            }),
            pos,
        )
    }

    fn parse_tuple_element_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        if self.parse_optional(SyntaxKind::DotDotDotToken) {
            let r#type = self.parse_type();
            return self.finish_node_data(
                NodeData::RestType(RestTypeData {
                    r#type: Some(r#type),
                }),
                pos,
            );
        }
        let r#type = self.parse_type();
        // Postfix `T?` (JSDocNullableType whose pos matches its inner type)
        // becomes an optional tuple element with the same range and flags.
        let rewrap = match &self.arena.node(r#type).data() {
            NodeData::JSDocNullableType(data) => data
                .r#type
                .filter(|inner| self.arena.node(r#type).pos == self.arena.node(*inner).pos),
            _ => None,
        };
        if let Some(inner) = rewrap {
            let node = self.arena.node(r#type);
            let (node_pos, node_end, node_flags) =
                (node.pos as usize, node.end as usize, node.flags);
            // Not finished again (it keeps the nullable type's range and
            // flags), but its inner type moves to it (tsgo sets the parent).
            let optional = self.arena.alloc_node(
                NodeData::OptionalType(OptionalTypeData {
                    r#type: Some(inner),
                }),
                node_pos,
                node_end,
                NodeFlags::from_bits(node_flags),
            );
            self.attach_children(optional);
            return optional;
        }
        r#type
    }

    fn is_next_token_colon_or_question_colon(&mut self) -> bool {
        self.next_token() == SyntaxKind::ColonToken
            || self.token() == SyntaxKind::QuestionToken
                && self.next_token() == SyntaxKind::ColonToken
    }

    fn is_tuple_element_name(&mut self) -> bool {
        if self.token() == SyntaxKind::DotDotDotToken {
            return token_is_identifier_or_keyword(self.next_token())
                && self.is_next_token_colon_or_question_colon();
        }
        token_is_identifier_or_keyword(self.token()) && self.is_next_token_colon_or_question_colon()
    }

    fn parse_tuple_element_name_or_tuple_element_type(&mut self) -> NodeId {
        if self.look_ahead(|parser| parser.is_tuple_element_name()) {
            let pos = self.node_pos();
            let dot_dot_dot_token = self.parse_optional_token(SyntaxKind::DotDotDotToken);
            let name = self.parse_identifier_name(None);
            let question_token = self.parse_optional_token(SyntaxKind::QuestionToken);
            self.parse_expected(SyntaxKind::ColonToken, None);
            let r#type = self.parse_tuple_element_type();
            return self.finish_node_data(
                NodeData::NamedTupleMember(NamedTupleMemberData {
                    dot_dot_dot_token,
                    name: Some(name),
                    question_token,
                    r#type: Some(r#type),
                }),
                pos,
            );
        }
        self.parse_tuple_element_type()
    }

    fn parse_tuple_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        let elements = self.parse_bracketed_list(
            ParsingContext::TupleElementTypes,
            |parser| Some(parser.parse_tuple_element_name_or_tuple_element_type()),
            SyntaxKind::OpenBracketToken,
            SyntaxKind::CloseBracketToken,
        );
        self.finish_node_data(
            NodeData::TupleType(TupleTypeData {
                elements: Some(elements),
            }),
            pos,
        )
    }

    fn parse_parenthesized_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::OpenParenToken, None);
        let r#type = self.parse_type();
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        self.finish_node_data(
            NodeData::ParenthesizedType(ParenthesizedTypeData {
                r#type: Some(r#type),
            }),
            pos,
        )
    }

    fn parse_modifiers_for_constructor_type(&mut self) -> Option<crate::NodeArrayId> {
        if self.token() != SyntaxKind::AbstractKeyword {
            return None;
        }
        let pos = self.node_pos();
        let modifier = self.parse_token_node();
        let end = self.arena.node(modifier).end as usize;
        Some(self.arena.alloc_array(
            &[modifier],
            pos,
            end,
            false,
            crate::NodeArrayRole::Modifiers,
        ))
    }

    fn parse_function_or_constructor_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        let modifiers = self.parse_modifiers_for_constructor_type();
        let is_constructor_type = self.parse_optional(SyntaxKind::NewKeyword);
        debug_assert!(
            modifiers.is_none() || is_constructor_type,
            "Per isStartOfFunctionOrConstructorType, a function type cannot have modifiers."
        );
        let type_parameters = self.parse_type_parameters();
        let parameters = self.parse_parameters(false, false);
        let r#type = self.parse_return_type(SyntaxKind::EqualsGreaterThanToken, false);
        let data = if is_constructor_type {
            NodeData::ConstructorType(ConstructorTypeData {
                modifiers,
                r#type,
                type_parameters,
                parameters: Some(parameters),
            })
        } else {
            NodeData::FunctionType(FunctionTypeData {
                modifiers,
                r#type,
                type_parameters,
                parameters: Some(parameters),
            })
        };
        self.finish_node_data(data, pos)
    }

    fn parse_keyword_and_no_dot(&mut self) -> Option<NodeId> {
        let node = self.parse_token_node();
        if self.token() == SyntaxKind::DotToken {
            None
        } else {
            Some(node)
        }
    }

    fn parse_literal_type_node(&mut self, negative: bool) -> NodeId {
        let pos = self.node_pos();
        if negative {
            self.next_token();
        }
        let mut expression = match self.token() {
            SyntaxKind::TrueKeyword | SyntaxKind::FalseKeyword | SyntaxKind::NullKeyword => {
                self.parse_token_node()
            }
            SyntaxKind::StringLiteral => self.parse_string_literal(),
            SyntaxKind::NumericLiteral => self.parse_numeric_literal(),
            SyntaxKind::BigIntLiteral => self.parse_big_int_literal(),
            SyntaxKind::NoSubstitutionTemplateLiteral => {
                self.parse_no_substitution_template_literal()
            }
            // parseLiteralTypeNode is only entered on literal starts.
            _ => self.parse_token_node(),
        };
        if negative {
            expression = self.finish_node_data(
                NodeData::PrefixUnaryExpression(PrefixUnaryExpressionData {
                    operator: SyntaxKind::MinusToken,
                    operand: Some(expression),
                }),
                pos,
            );
        }
        self.finish_node_data(
            NodeData::LiteralType(LiteralTypeData {
                literal: Some(expression),
            }),
            pos,
        )
    }

    fn is_start_of_type_of_import_type(&mut self) -> bool {
        self.next_token();
        self.token() == SyntaxKind::ImportKeyword
    }

    /// tsc-port: parseImportType @6.0.3
    /// tsc-hash: 5e0521eb06a60098914af1988238d0754a3f63ab1e0efe09b8b71dfe51a78524
    /// tsc-span: _tsc.js:31291-31329
    fn parse_import_type(&mut self) -> NodeId {
        self.source_flags |= NodeFlags::POSSIBLY_CONTAINS_DYNAMIC_IMPORT;
        let pos = self.node_pos();
        let is_type_of = self.parse_optional(SyntaxKind::TypeOfKeyword);
        self.parse_expected(SyntaxKind::ImportKeyword, None);
        self.parse_expected(SyntaxKind::OpenParenToken, None);
        let argument = self.parse_type();
        let mut attributes = None;
        if self.parse_optional(SyntaxKind::CommaToken) {
            let open_brace_position = self.scanner.token_start();
            self.parse_expected(SyntaxKind::OpenBraceToken, None);
            // tsc parseImportType captures currentToken() BEFORE the
            // keyword advance and threads it into parseImportAttributes
            // — the with/assert discriminator lives on the attributes
            // node (checkImportType's 2880 row reads it).
            let keyword = self.token();
            if matches!(
                self.token(),
                SyntaxKind::WithKeyword | SyntaxKind::AssertKeyword
            ) {
                // tsgo parseImportType (TypeScript 7.1): the `assert` form is a
                // parse error at the keyword (tsc 6.0: checkImportType, at the
                // attributes' `{`).
                if keyword == SyntaxKind::AssertKeyword {
                    self.parse_deprecation_at_current_token(
                        &gen::Import_assertions_have_been_replaced_by_import_attributes_Use_with_instead_of_assert,
                    );
                }
                self.next_token();
            } else {
                self.parse_error_at_current_token(
                    &gen::_0_expected,
                    &[&token_to_string(SyntaxKind::WithKeyword)],
                );
            }
            self.parse_expected(SyntaxKind::ColonToken, None);
            attributes = Some(self.parse_import_attributes(keyword, true));
            self.parse_optional(SyntaxKind::CommaToken);
            self.parse_expected_close_brace_with_last_error_related(open_brace_position);
        }
        self.parse_expected(SyntaxKind::CloseParenToken, None);
        let qualifier = if self.parse_optional(SyntaxKind::DotToken) {
            Some(self.parse_entity_name_of_type_reference())
        } else {
            None
        };
        let type_arguments = self.parse_type_arguments_of_type_reference();
        self.finish_node_data(
            NodeData::ImportType(ImportTypeData {
                is_type_of,
                argument: Some(argument),
                attributes,
                qualifier,
                type_arguments,
            }),
            pos,
        )
    }

    /// tsc-port: parseImportAttributes @6.0.3
    /// tsc-hash: fa198931880f0285c230e25010b2b3d434b98f087ce3a4a8074627df45f43539
    /// tsc-span: _tsc.js:34481-34521
    fn parse_import_attributes(&mut self, keyword: SyntaxKind, skip_keyword: bool) -> NodeId {
        let pos = self.node_pos();
        if !skip_keyword {
            // tsgo parseImportAttributes (TypeScript 7.1): the `assert` form is a
            // parse error at the keyword (tsc 6.0 reported it from the checker).
            if keyword == SyntaxKind::AssertKeyword {
                self.parse_deprecation_at_current_token(
                    &gen::Import_assertions_have_been_replaced_by_import_attributes_Use_with_instead_of_assert,
                );
            }
            self.parse_expected(keyword, None);
        }
        let open_brace_position = self.scanner.token_start();
        let open_brace_parsed = self.parse_expected(SyntaxKind::OpenBraceToken, None);
        let (elements, multi_line) = if open_brace_parsed {
            let multi_line = self.scanner.has_preceding_line_break();
            let elements = self.parse_delimited_list(
                ParsingContext::ImportAttributes,
                |parser| Some(parser.parse_import_attribute()),
                true,
            );
            self.parse_expected_close_brace_with_last_error_related(open_brace_position);
            (elements, multi_line)
        } else {
            (self.arena.empty_array(self.node_pos()), false)
        };
        self.finish_node_data(
            NodeData::ImportAttributes(ImportAttributesData {
                token: keyword,
                elements: Some(elements),
                multi_line: Some(multi_line),
            }),
            pos,
        )
    }

    fn parse_import_attribute(&mut self) -> NodeId {
        let pos = self.node_pos();
        let name = if token_is_identifier_or_keyword(self.token()) {
            self.parse_identifier_name(None)
        } else {
            self.parse_string_literal()
        };
        self.parse_expected(SyntaxKind::ColonToken, None);
        let value = self.parse_assignment_expression_or_higher(true);
        self.finish_node_data(
            NodeData::ImportAttribute(ImportAttributeData {
                name: Some(name),
                value: Some(value),
            }),
            pos,
        )
    }

    fn parse_non_array_type(&mut self) -> NodeId {
        match self.token() {
            SyntaxKind::AnyKeyword
            | SyntaxKind::UnknownKeyword
            | SyntaxKind::StringKeyword
            | SyntaxKind::NumberKeyword
            | SyntaxKind::BigIntKeyword
            | SyntaxKind::SymbolKeyword
            | SyntaxKind::BooleanKeyword
            | SyntaxKind::UndefinedKeyword
            | SyntaxKind::NeverKeyword
            | SyntaxKind::ObjectKeyword => {
                match self.try_parse(|parser| parser.parse_keyword_and_no_dot()) {
                    Some(node) => node,
                    None => self.parse_type_reference(),
                }
            }
            SyntaxKind::AsteriskEqualsToken => {
                // `*=` in a type position is a JSDoc all-type followed by `=`.
                self.scanner.re_scan_asterisk_equals_token();
                self.parse_jsdoc_all_type()
            }
            SyntaxKind::AsteriskToken => self.parse_jsdoc_all_type(),
            SyntaxKind::QuestionQuestionToken => {
                // `??` splits into `?` heading a JSDoc nullable type.
                self.scanner.re_scan_question_token();
                self.parse_jsdoc_nullable_type()
            }
            SyntaxKind::QuestionToken => self.parse_jsdoc_nullable_type(),
            // tsgo has no Closure `function(…)` type: `function` is a type
            // name (parser.go:2804-2890).
            SyntaxKind::ExclamationToken => self.parse_jsdoc_non_nullable_type(),
            SyntaxKind::NoSubstitutionTemplateLiteral
            | SyntaxKind::StringLiteral
            | SyntaxKind::NumericLiteral
            | SyntaxKind::BigIntLiteral
            | SyntaxKind::TrueKeyword
            | SyntaxKind::FalseKeyword
            | SyntaxKind::NullKeyword => self.parse_literal_type_node(false),
            SyntaxKind::MinusToken => {
                if self.look_ahead(|parser| parser.next_token_is_numeric_or_big_int_literal()) {
                    self.parse_literal_type_node(true)
                } else {
                    self.parse_type_reference()
                }
            }
            SyntaxKind::VoidKeyword => self.parse_token_node(),
            SyntaxKind::ThisKeyword => {
                let this_keyword = self.parse_this_type_node();
                if self.token() == SyntaxKind::IsKeyword && !self.scanner.has_preceding_line_break()
                {
                    self.parse_this_type_predicate(this_keyword)
                } else {
                    this_keyword
                }
            }
            SyntaxKind::TypeOfKeyword => {
                if self.look_ahead(|parser| parser.is_start_of_type_of_import_type()) {
                    self.parse_import_type()
                } else {
                    self.parse_type_query()
                }
            }
            SyntaxKind::OpenBraceToken => {
                if self.look_ahead(|parser| parser.is_start_of_mapped_type()) {
                    self.parse_mapped_type()
                } else {
                    self.parse_type_literal()
                }
            }
            SyntaxKind::OpenBracketToken => self.parse_tuple_type(),
            SyntaxKind::OpenParenToken => self.parse_parenthesized_type(),
            SyntaxKind::ImportKeyword => self.parse_import_type(),
            SyntaxKind::AssertsKeyword => {
                if self
                    .look_ahead(|parser| parser.next_token_is_identifier_or_keyword_on_same_line())
                {
                    self.parse_asserts_type_predicate()
                } else {
                    self.parse_type_reference()
                }
            }
            SyntaxKind::TemplateHead => self.parse_template_type(),
            _ => self.parse_type_reference(),
        }
    }

    fn parse_postfix_type_or_higher(&mut self) -> NodeId {
        let pos = self.node_pos();
        let mut r#type = self.parse_non_array_type();
        while !self.scanner.has_preceding_line_break() {
            match self.token() {
                SyntaxKind::ExclamationToken => {
                    self.next_token();
                    r#type = self.finish_node_data(
                        NodeData::JSDocNonNullableType(JSDocNonNullableTypeData {
                            r#type: Some(r#type),
                            postfix: true,
                        }),
                        pos,
                    );
                }
                SyntaxKind::QuestionToken => {
                    // A `?` that begins a conditional type's branches is not
                    // a postfix nullable marker.
                    if self.look_ahead(|parser| parser.next_token_is_start_of_type()) {
                        return r#type;
                    }
                    self.next_token();
                    r#type = self.finish_node_data(
                        NodeData::JSDocNullableType(JSDocNullableTypeData {
                            r#type: Some(r#type),
                            postfix: true,
                        }),
                        pos,
                    );
                }
                SyntaxKind::OpenBracketToken => {
                    self.parse_expected(SyntaxKind::OpenBracketToken, None);
                    if self.is_start_of_type(false) {
                        let index_type = self.parse_type();
                        self.parse_expected(SyntaxKind::CloseBracketToken, None);
                        r#type = self.finish_node_data(
                            NodeData::IndexedAccessType(IndexedAccessTypeData {
                                object_type: Some(r#type),
                                index_type: Some(index_type),
                            }),
                            pos,
                        );
                    } else {
                        self.parse_expected(SyntaxKind::CloseBracketToken, None);
                        r#type = self.finish_node_data(
                            NodeData::ArrayType(ArrayTypeData {
                                element_type: Some(r#type),
                            }),
                            pos,
                        );
                    }
                }
                _ => return r#type,
            }
        }
        r#type
    }

    fn next_token_is_start_of_type(&mut self) -> bool {
        self.next_token();
        self.is_start_of_type(false)
    }

    fn parse_type_operator(&mut self, operator: SyntaxKind) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(operator, None);
        let r#type = self.parse_type_operator_or_higher();
        self.finish_node_data(
            NodeData::TypeOperator(TypeOperatorData {
                operator,
                r#type: Some(r#type),
            }),
            pos,
        )
    }

    fn try_parse_constraint_of_infer_type(&mut self) -> Option<NodeId> {
        if self.parse_optional(SyntaxKind::ExtendsKeyword) {
            let constraint = self.disallow_conditional_types_and(|parser| parser.parse_type());
            if self.in_disallow_conditional_types_context()
                || self.token() != SyntaxKind::QuestionToken
            {
                return Some(constraint);
            }
        }
        None
    }

    fn parse_type_parameter_of_infer_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        let name = self.parse_identifier_or_missing();
        let constraint = self.try_parse(|parser| parser.try_parse_constraint_of_infer_type());
        self.finish_node_data(
            NodeData::TypeParameter(TypeParameterData {
                modifiers: None,
                name: Some(name),
                constraint,
                r#default: None,
                expression: None,
            }),
            pos,
        )
    }

    fn parse_infer_type(&mut self) -> NodeId {
        let pos = self.node_pos();
        self.parse_expected(SyntaxKind::InferKeyword, None);
        let type_parameter = self.parse_type_parameter_of_infer_type();
        self.finish_node_data(
            NodeData::InferType(InferTypeData {
                type_parameter: Some(type_parameter),
            }),
            pos,
        )
    }

    fn parse_type_operator_or_higher(&mut self) -> NodeId {
        match self.token() {
            SyntaxKind::KeyOfKeyword | SyntaxKind::UniqueKeyword | SyntaxKind::ReadonlyKeyword => {
                self.parse_type_operator(self.token())
            }
            SyntaxKind::InferKeyword => self.parse_infer_type(),
            _ => self.allow_conditional_types_and(|parser| parser.parse_postfix_type_or_higher()),
        }
    }

    fn parse_function_or_constructor_type_to_error(
        &mut self,
        is_in_union_type: bool,
    ) -> Option<NodeId> {
        if !self.is_start_of_function_type_or_constructor_type() {
            return None;
        }
        let r#type = self.parse_function_or_constructor_type();
        let message: &'static DiagnosticMessage = if self.arena.node(r#type).kind
            == SyntaxKind::FunctionType
        {
            if is_in_union_type {
                &gen::Function_type_notation_must_be_parenthesized_when_used_in_a_union_type
            } else {
                &gen::Function_type_notation_must_be_parenthesized_when_used_in_an_intersection_type
            }
        } else if is_in_union_type {
            &gen::Constructor_type_notation_must_be_parenthesized_when_used_in_a_union_type
        } else {
            &gen::Constructor_type_notation_must_be_parenthesized_when_used_in_an_intersection_type
        };
        let node = self.arena.node(r#type);
        let (start, length) = (node.pos as usize, (node.end - node.pos) as usize);
        self.parse_error_at_position(start, length, message, &[]);
        Some(r#type)
    }

    fn parse_union_or_intersection_type(
        &mut self,
        operator: SyntaxKind,
        parse_constituent_type: impl Fn(&mut Self) -> NodeId,
        create_type_node: impl FnOnce(crate::NodeArrayId) -> NodeData,
    ) -> NodeId {
        let pos = self.node_pos();
        let is_union_type = operator == SyntaxKind::BarToken;
        let has_leading_operator = self.parse_optional(operator);
        let mut r#type = if has_leading_operator {
            self.parse_function_or_constructor_type_to_error(is_union_type)
                .unwrap_or_else(|| parse_constituent_type(self))
        } else {
            parse_constituent_type(self)
        };
        if self.token() == operator || has_leading_operator {
            let mark = self.start_node_list();
            self.node_stack.push(r#type);
            while self.parse_optional(operator) {
                let next = self
                    .parse_function_or_constructor_type_to_error(is_union_type)
                    .unwrap_or_else(|| parse_constituent_type(self));
                self.node_stack.push(next);
            }
            let array = self.finish_node_list(
                mark,
                pos,
                self.node_pos(),
                false,
                crate::NodeArrayRole::Children,
            );
            r#type = self.finish_node_data(create_type_node(array), pos);
        }
        r#type
    }

    fn parse_intersection_type_or_higher(&mut self) -> NodeId {
        self.parse_union_or_intersection_type(
            SyntaxKind::AmpersandToken,
            Self::parse_type_operator_or_higher,
            |types| NodeData::IntersectionType(IntersectionTypeData { types: Some(types) }),
        )
    }

    fn parse_union_type_or_higher(&mut self) -> NodeId {
        self.parse_union_or_intersection_type(
            SyntaxKind::BarToken,
            Self::parse_intersection_type_or_higher,
            |types| NodeData::UnionType(UnionTypeData { types: Some(types) }),
        )
    }

    fn next_token_is_new_keyword(&mut self) -> bool {
        self.next_token();
        self.token() == SyntaxKind::NewKeyword
    }

    fn is_start_of_function_type_or_constructor_type(&mut self) -> bool {
        if self.token() == SyntaxKind::LessThanToken {
            return true;
        }
        if self.token() == SyntaxKind::OpenParenToken
            && self.look_ahead(|parser| parser.is_unambiguously_start_of_function_type())
        {
            return true;
        }
        self.token() == SyntaxKind::NewKeyword
            || self.token() == SyntaxKind::AbstractKeyword
                && self.look_ahead(|parser| parser.next_token_is_new_keyword())
    }

    fn skip_parameter_start(&mut self) -> bool {
        if self.is_modifier_kind(self.token()) {
            self.parse_modifiers(false, false, false);
        }
        if self.is_identifier() || self.token() == SyntaxKind::ThisKeyword {
            self.next_token();
            return true;
        }
        if matches!(
            self.token(),
            SyntaxKind::OpenBracketToken | SyntaxKind::OpenBraceToken
        ) {
            let previous_error_count = self.parse_diagnostics.len();
            self.parse_identifier_or_pattern(None);
            return previous_error_count == self.parse_diagnostics.len();
        }
        false
    }

    fn is_unambiguously_start_of_function_type(&mut self) -> bool {
        self.next_token();
        if matches!(
            self.token(),
            SyntaxKind::CloseParenToken | SyntaxKind::DotDotDotToken
        ) {
            return true;
        }
        if self.skip_parameter_start() {
            if matches!(
                self.token(),
                SyntaxKind::ColonToken
                    | SyntaxKind::CommaToken
                    | SyntaxKind::QuestionToken
                    | SyntaxKind::EqualsToken
            ) {
                return true;
            }
            if self.token() == SyntaxKind::CloseParenToken {
                self.next_token();
                if self.token() == SyntaxKind::EqualsGreaterThanToken {
                    return true;
                }
            }
        }
        false
    }

    fn parse_type_or_type_predicate(&mut self) -> NodeId {
        let pos = self.node_pos();
        let type_predicate_variable = if self.is_identifier() {
            self.try_parse(|parser| parser.parse_type_predicate_prefix())
        } else {
            None
        };
        let r#type = self.parse_type();
        if let Some(parameter_name) = type_predicate_variable {
            self.finish_node_data(
                NodeData::TypePredicate(TypePredicateData {
                    asserts_modifier: None,
                    parameter_name: Some(parameter_name),
                    r#type: Some(r#type),
                }),
                pos,
            )
        } else {
            r#type
        }
    }

    fn parse_type_predicate_prefix(&mut self) -> Option<NodeId> {
        let id = self.parse_identifier();
        if self.token() == SyntaxKind::IsKeyword && !self.scanner.has_preceding_line_break() {
            self.next_token();
            Some(id)
        } else {
            None
        }
    }

    fn parse_asserts_type_predicate(&mut self) -> NodeId {
        let pos = self.node_pos();
        let asserts_modifier = self.parse_expected_token(SyntaxKind::AssertsKeyword, None);
        let parameter_name = if self.token() == SyntaxKind::ThisKeyword {
            self.parse_this_type_node()
        } else {
            self.parse_identifier_or_missing()
        };
        let r#type = if self.parse_optional(SyntaxKind::IsKeyword) {
            Some(self.parse_type())
        } else {
            None
        };
        self.finish_node_data(
            NodeData::TypePredicate(TypePredicateData {
                asserts_modifier: Some(asserts_modifier),
                parameter_name: Some(parameter_name),
                r#type,
            }),
            pos,
        )
    }

    fn parse_type(&mut self) -> NodeId {
        if self.context_flags.bits() & NodeFlags::TYPE_EXCLUDES_FLAGS.bits() != 0 {
            return self.do_in_context(NodeFlags::NONE, NodeFlags::TYPE_EXCLUDES_FLAGS, |parser| {
                parser.parse_type()
            });
        }
        if self.is_start_of_function_type_or_constructor_type() {
            return self.parse_function_or_constructor_type();
        }
        let pos = self.node_pos();
        let r#type = self.parse_union_type_or_higher();
        if !self.in_disallow_conditional_types_context()
            && !self.scanner.has_preceding_line_break()
            && self.parse_optional(SyntaxKind::ExtendsKeyword)
        {
            // The extends type is never itself conditional; its branches are.
            let extends_type = self.disallow_conditional_types_and(|parser| parser.parse_type());
            self.parse_expected(SyntaxKind::QuestionToken, None);
            let true_type = self.allow_conditional_types_and(|parser| parser.parse_type());
            self.parse_expected(SyntaxKind::ColonToken, None);
            let false_type = self.allow_conditional_types_and(|parser| parser.parse_type());
            return self.finish_node_data(
                NodeData::ConditionalType(ConditionalTypeData {
                    check_type: Some(r#type),
                    extends_type: Some(extends_type),
                    true_type: Some(true_type),
                    false_type: Some(false_type),
                }),
                pos,
            );
        }
        r#type
    }

    fn allow_conditional_types_and<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.do_in_context(
            NodeFlags::NONE,
            NodeFlags::DISALLOW_CONDITIONAL_TYPES_CONTEXT,
            f,
        )
    }

    fn disallow_conditional_types_and<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.do_in_context(
            NodeFlags::DISALLOW_CONDITIONAL_TYPES_CONTEXT,
            NodeFlags::NONE,
            f,
        )
    }

    fn in_disallow_conditional_types_context(&self) -> bool {
        self.context_flags.bits() & NodeFlags::DISALLOW_CONDITIONAL_TYPES_CONTEXT.bits() != 0
    }

    fn parse_initializer(&mut self) -> Option<NodeId> {
        if self.parse_optional(SyntaxKind::EqualsToken) {
            Some(self.parse_assignment_expression_or_higher(true))
        } else {
            None
        }
    }

    fn parse_semicolon(&mut self) {
        if !self.try_parse_semicolon() {
            self.parse_error_at_current_token(&gen::_0_expected, &[&";"]);
        }
    }

    /// tsc parseErrorForMissingSemicolonAfter.
    fn parse_error_for_missing_semicolon_after(&mut self, node: NodeId) {
        if self.arena.node(node).kind == SyntaxKind::TaggedTemplateExpression {
            let template = match &self.arena.node(node).data() {
                NodeData::TaggedTemplateExpression(data) => data.template,
                _ => None,
            };
            if let Some(template) = template {
                let start = crate::scanner::skip_trivia(
                    self.scanner.text(),
                    self.arena.node(template).pos as usize,
                );
                let end = self.arena.node(template).end as usize;
                self.parse_error_at_position(
                    start,
                    end - start,
                    &gen::Module_declaration_names_may_only_use_or_quoted_strings,
                    &[],
                );
            }
            return;
        }
        let expression_text = match &self.arena.node(node).data() {
            NodeData::Identifier(data) => Some(data.text().to_owned()),
            _ => None,
        };
        let Some(expression_text) = expression_text.filter(|text| is_identifier_text(text)) else {
            self.parse_error_at_current_token(
                &gen::_0_expected,
                &[&token_to_string(SyntaxKind::SemicolonToken)],
            );
            return;
        };
        let pos =
            crate::scanner::skip_trivia(self.scanner.text(), self.arena.node(node).pos as usize);
        let node_end = self.arena.node(node).end as usize;
        match expression_text.as_str() {
            "const" | "let" | "var" => {
                self.parse_error_at_position(
                    pos,
                    node_end - pos,
                    &gen::Variable_declaration_not_allowed_at_this_location,
                    &[],
                );
                return;
            }
            "declare" => {
                // A `declare` heading an unsupported construct recovers
                // silently; the checker owns the follow-up errors.
                return;
            }
            "interface" => {
                self.parse_error_for_invalid_name(
                    &gen::Interface_name_cannot_be_0,
                    &gen::Interface_must_be_given_a_name,
                    SyntaxKind::OpenBraceToken,
                );
                return;
            }
            "is" => {
                let token_start = self.scanner.token_start();
                self.parse_error_at_position(
                    pos,
                    token_start - pos,
                    &gen::A_type_predicate_is_only_allowed_in_return_type_position_for_functions_and_methods,
                    &[],
                );
                return;
            }
            "module" | "namespace" => {
                self.parse_error_for_invalid_name(
                    &gen::Namespace_name_cannot_be_0,
                    &gen::Namespace_must_be_given_a_name,
                    SyntaxKind::OpenBraceToken,
                );
                return;
            }
            "type" => {
                self.parse_error_for_invalid_name(
                    &gen::Type_alias_name_cannot_be_0,
                    &gen::Type_alias_must_be_given_a_name,
                    SyntaxKind::EqualsToken,
                );
                return;
            }
            _ => {}
        }
        let suggestion = get_spelling_suggestion(&expression_text, VIABLE_KEYWORD_SUGGESTIONS)
            .map(str::to_owned)
            .or_else(|| get_space_suggestion(&expression_text));
        if let Some(suggestion) = suggestion {
            self.parse_error_at_position(
                pos,
                node_end - pos,
                &gen::Unknown_keyword_or_identifier_Did_you_mean_0,
                &[&suggestion],
            );
            return;
        }
        if self.token() == SyntaxKind::Unknown {
            return;
        }
        self.parse_error_at_position(
            pos,
            node_end - pos,
            &gen::Unexpected_keyword_or_identifier,
            &[],
        );
    }

    fn parse_error_for_invalid_name(
        &mut self,
        name_diagnostic: &'static DiagnosticMessage,
        blank_diagnostic: &'static DiagnosticMessage,
        token_if_blank_name: SyntaxKind,
    ) {
        if self.token() == token_if_blank_name {
            self.parse_error_at_current_token(blank_diagnostic, &[]);
        } else {
            let name = self.current_token_value();
            self.parse_error_at_current_token(name_diagnostic, &[&name]);
        }
    }

    /// tsc parseSemicolonAfterPropertyName.
    fn parse_semicolon_after_property_name(
        &mut self,
        name: NodeId,
        r#type: Option<NodeId>,
        initializer: Option<NodeId>,
    ) {
        if self.token() == SyntaxKind::AtToken && !self.scanner.has_preceding_line_break() {
            self.parse_error_at_current_token(
                &gen::Decorators_must_precede_the_name_and_all_keywords_of_property_declarations,
                &[],
            );
            return;
        }
        if self.token() == SyntaxKind::OpenParenToken {
            self.parse_error_at_current_token(
                &gen::Cannot_start_a_function_call_in_a_type_annotation,
                &[],
            );
            self.record_token_skip(ParseTokenSkipSite::TypeAnnotationCall);
            self.next_token();
            return;
        }
        if r#type.is_some() && !self.can_parse_semicolon() {
            if initializer.is_some() {
                self.parse_error_at_current_token(
                    &gen::_0_expected,
                    &[&token_to_string(SyntaxKind::SemicolonToken)],
                );
            } else {
                self.parse_error_at_current_token(&gen::Expected_for_property_initializer, &[]);
            }
            return;
        }
        if self.try_parse_semicolon() {
            return;
        }
        if initializer.is_some() {
            self.parse_error_at_current_token(
                &gen::_0_expected,
                &[&token_to_string(SyntaxKind::SemicolonToken)],
            );
            return;
        }
        self.parse_error_for_missing_semicolon_after(name);
    }

    fn try_parse_semicolon(&mut self) -> bool {
        if self.parse_optional(SyntaxKind::SemicolonToken) {
            true
        } else {
            self.can_parse_semicolon()
        }
    }

    /// tsc parseExpectedToken.
    fn parse_expected_token(
        &mut self,
        kind: SyntaxKind,
        message: Option<&'static DiagnosticMessage>,
    ) -> NodeId {
        match self.parse_optional_token(kind) {
            Some(token) => token,
            None => {
                let message = message.unwrap_or(&gen::_0_expected);
                self.create_missing_node(kind, false, Some(message), &[&token_to_string(kind)])
            }
        }
    }

    fn node_is_present(&self, id: NodeId) -> bool {
        let node = self.arena.node(id);
        node.pos != node.end || node.kind == SyntaxKind::EndOfFileToken
    }

    fn parse_optional_token(&mut self, kind: SyntaxKind) -> Option<NodeId> {
        if self.token() == kind {
            Some(self.parse_token_node())
        } else {
            None
        }
    }

    fn allow_in<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.do_in_context(NodeFlags::NONE, NodeFlags::DISALLOW_IN_CONTEXT, f)
    }

    fn disallow_in<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.do_in_context(NodeFlags::DISALLOW_IN_CONTEXT, NodeFlags::NONE, f)
    }

    fn in_disallow_in_context(&self) -> bool {
        self.context_flags.contains(NodeFlags::DISALLOW_IN_CONTEXT)
    }

    fn in_decorator_context(&self) -> bool {
        self.context_flags.contains(NodeFlags::DECORATOR_CONTEXT)
    }

    fn set_context_flag(&mut self, value: bool, flag: NodeFlags) {
        self.context_flags = if value {
            self.context_flags | flag
        } else {
            NodeFlags::from_bits(self.context_flags.bits() & !flag.bits())
        };
    }

    fn set_decorator_context(&mut self, value: bool) {
        self.set_context_flag(value, NodeFlags::DECORATOR_CONTEXT);
    }

    fn set_yield_context(&mut self, value: bool) {
        self.set_context_flag(value, NodeFlags::YIELD_CONTEXT);
    }

    fn set_await_context(&mut self, value: bool) {
        self.set_context_flag(value, NodeFlags::AWAIT_CONTEXT);
    }

    fn in_await_context(&self) -> bool {
        self.context_flags.contains(NodeFlags::AWAIT_CONTEXT)
    }

    fn in_yield_context(&self) -> bool {
        self.context_flags.contains(NodeFlags::YIELD_CONTEXT)
    }

    /// The tsc parseForOrForInOrForOfStatement initializer condition: keyword
    /// declarations, `using` with the disallow-of lookahead, `await using`.
    fn is_variable_statement_start(&mut self) -> bool {
        matches!(
            self.token(),
            SyntaxKind::VarKeyword | SyntaxKind::LetKeyword | SyntaxKind::ConstKeyword
        ) || (self.token() == SyntaxKind::UsingKeyword
            && self.look_ahead(|parser| {
                parser.next_token_is_binding_identifier_or_start_of_destructuring_on_same_line(true)
            }))
            || (self.token() == SyntaxKind::AwaitKeyword
                && self.look_ahead(|parser| {
                    parser
                        .next_token_is_using_keyword_then_binding_identifier_or_start_of_object_destructuring_on_same_line(false)
                }))
    }

    fn is_let_declaration(&mut self) -> bool {
        self.look_ahead(|parser| {
            parser.next_token();
            parser.is_binding_identifier_or_private_identifier_or_pattern()
        })
    }

    /// tsc nextTokenIsBindingIdentifierOrStartOfDestructuringOnSameLine.
    fn next_token_is_binding_identifier_or_start_of_destructuring_on_same_line(
        &mut self,
        disallow_of: bool,
    ) -> bool {
        self.next_token();
        if disallow_of && self.token() == SyntaxKind::OfKeyword {
            return self
                .look_ahead(|parser| parser.next_token_is_equals_or_semicolon_or_colon_token());
        }
        (self.is_binding_identifier() || self.token() == SyntaxKind::OpenBraceToken)
            && !self.scanner.has_preceding_line_break()
    }

    fn next_token_is_equals_or_semicolon_or_colon_token(&mut self) -> bool {
        self.next_token();
        matches!(
            self.token(),
            SyntaxKind::EqualsToken | SyntaxKind::SemicolonToken | SyntaxKind::ColonToken
        )
    }

    /// tsc nextTokenIsUsingKeywordThenBindingIdentifierOrStartOfObjectDestructuringOnSameLine.
    fn next_token_is_using_keyword_then_binding_identifier_or_start_of_object_destructuring_on_same_line(
        &mut self,
        disallow_of: bool,
    ) -> bool {
        if self.next_token() == SyntaxKind::UsingKeyword {
            return self.next_token_is_binding_identifier_or_start_of_destructuring_on_same_line(
                disallow_of,
            );
        }
        false
    }

    /// tsc isUsingDeclaration; callers guard on token() == UsingKeyword.
    fn is_using_declaration(&mut self) -> bool {
        self.look_ahead(|parser| {
            parser.next_token_is_binding_identifier_or_start_of_destructuring_on_same_line(false)
        })
    }

    /// tsc isAwaitUsingDeclaration; callers guard on token() == AwaitKeyword.
    fn is_await_using_declaration(&mut self) -> bool {
        self.look_ahead(|parser| {
            parser
                .next_token_is_using_keyword_then_binding_identifier_or_start_of_object_destructuring_on_same_line(false)
        })
    }

    fn is_start_of_declaration(&mut self) -> bool {
        self.look_ahead(|parser| parser.is_declaration())
    }

    fn is_declaration(&mut self) -> bool {
        loop {
            match self.token() {
                SyntaxKind::VarKeyword
                | SyntaxKind::LetKeyword
                | SyntaxKind::ConstKeyword
                | SyntaxKind::FunctionKeyword
                | SyntaxKind::ClassKeyword
                | SyntaxKind::EnumKeyword => return true,
                SyntaxKind::UsingKeyword => return self.is_using_declaration(),
                SyntaxKind::AwaitKeyword => return self.is_await_using_declaration(),
                // 'declare'/'module'/'namespace'/'interface'/'type' are legal
                // identifiers; only a same-line identifier after them commits
                // to the declaration reading (tsc isDeclaration).
                SyntaxKind::InterfaceKeyword
                | SyntaxKind::TypeKeyword
                | SyntaxKind::DeferKeyword
                | SyntaxKind::SourceKeyword => {
                    return self.next_token_is_identifier_on_same_line();
                }
                SyntaxKind::ModuleKeyword | SyntaxKind::NamespaceKeyword => {
                    return self.next_token_is_identifier_or_string_literal_on_same_line();
                }
                SyntaxKind::AbstractKeyword
                | SyntaxKind::AccessorKeyword
                | SyntaxKind::AsyncKeyword
                | SyntaxKind::DeclareKeyword
                | SyntaxKind::PrivateKeyword
                | SyntaxKind::ProtectedKeyword
                | SyntaxKind::PublicKeyword
                | SyntaxKind::ReadonlyKeyword => {
                    let previous_token = self.token();
                    self.next_token();
                    if self.scanner.has_preceding_line_break() {
                        return false;
                    }
                    if previous_token == SyntaxKind::DeclareKeyword
                        && self.token() == SyntaxKind::TypeKeyword
                    {
                        return true;
                    }
                }
                SyntaxKind::GlobalKeyword => {
                    self.next_token();
                    return matches!(
                        self.token(),
                        SyntaxKind::OpenBraceToken
                            | SyntaxKind::Identifier
                            | SyntaxKind::ExportKeyword
                    );
                }
                SyntaxKind::ImportKeyword => {
                    self.next_token();
                    return matches!(
                        self.token(),
                        SyntaxKind::DeferKeyword
                            | SyntaxKind::SourceKeyword
                            | SyntaxKind::StringLiteral
                            | SyntaxKind::AsteriskToken
                            | SyntaxKind::OpenBraceToken
                    ) || token_is_identifier_or_keyword(self.token());
                }
                SyntaxKind::ExportKeyword => {
                    let mut current_token = self.next_token();
                    if current_token == SyntaxKind::TypeKeyword {
                        current_token = self.look_ahead(|parser| parser.next_token());
                    }
                    if matches!(
                        current_token,
                        SyntaxKind::EqualsToken
                            | SyntaxKind::AsteriskToken
                            | SyntaxKind::OpenBraceToken
                            | SyntaxKind::DefaultKeyword
                            | SyntaxKind::AsKeyword
                            | SyntaxKind::AtToken
                    ) {
                        return true;
                    }
                }
                SyntaxKind::StaticKeyword => {
                    self.next_token();
                }
                _ => return false,
            }
        }
    }

    fn next_token_is_identifier_on_same_line(&mut self) -> bool {
        self.next_token();
        !self.scanner.has_preceding_line_break() && self.is_identifier()
    }

    fn next_token_is_identifier_or_string_literal_on_same_line(&mut self) -> bool {
        self.next_token();
        !self.scanner.has_preceding_line_break()
            && (self.is_identifier() || self.token() == SyntaxKind::StringLiteral)
    }

    fn is_identifier_node(&self, id: NodeId) -> bool {
        self.arena.node(id).kind == SyntaxKind::Identifier
    }

    fn current_token_value(&self) -> JsString {
        if self.scanner.token_value().is_empty() {
            token_to_string(self.token()).into()
        } else {
            self.scanner.token_value().to_owned()
        }
    }

    // Identifier/private/numeric/regexp token consumers are scalar by grammar.
    // Diagnostic arguments use current_token_value instead, including literals.
    /// The escaped name of the current identifier token (tsc factory
    /// createIdentifier: escapedText is the ESCAPED form; idText stays raw).
    #[inline(always)]
    fn current_token_name(&mut self) -> tsc_types::EscapedName {
        if let Some(range) = self.scanner.token_value_source_range() {
            if !range.is_empty() {
                return self.names.escape_source_range(self.source_text, range);
            }
        }
        self.current_token_name_from_value()
    }

    // Escapes and tokens without a source range need the scanner's
    // decoded value or the token spelling.
    #[inline(never)]
    fn current_token_name_from_value(&mut self) -> tsc_types::EscapedName {
        let value = self.scanner.token_value();
        if value.is_empty() {
            return tsc_types::EscapedName::escape(token_to_string(self.token()).as_str().into());
        }
        self.names.escape(value)
    }

    fn current_token_text(&self) -> String {
        let value = self.scanner.token_value_str();
        if value.is_empty() {
            return token_to_string(self.token());
        }
        value.to_owned()
    }

    /// tsc isFileProbablyExternalModule: the first statement that is an
    /// import/export form or carries an export modifier, else import.meta.
    fn is_file_probably_external_module(&self, statements: crate::NodeArrayId) -> Option<NodeId> {
        let statements = &self.arena.node_array(statements).nodes;
        statements
            .iter()
            .copied()
            .find(|statement| self.is_an_external_module_indicator_node(*statement))
            .or_else(|| {
                // tsgo getImportMetaIfNecessary (ast/parseoptions.go:101):
                // a fresh parse records every possible import.meta. Reused
                // subtrees do not accumulate source_flags here, so an
                // incremental parse keeps the existing search.
                if self.syntax_cursor.is_none()
                    && !self
                        .source_flags
                        .contains(NodeFlags::POSSIBLY_CONTAINS_IMPORT_META)
                {
                    return None;
                }
                statements
                    .iter()
                    .copied()
                    .find_map(|statement| self.walk_tree_for_import_meta(statement))
            })
    }

    /// tsc-port: isAnExternalModuleIndicatorNode @6.0.3
    /// tsc-hash: 475b74b710937306ea99d57073cd1e1d5fc509fec2724ad81664420b57e339c3
    /// tsc-span: _tsc.js:28304-28306
    fn is_an_external_module_indicator_node(&self, id: NodeId) -> bool {
        let node = self.arena.node(id);
        match &node.data() {
            NodeData::ImportEqualsDeclaration(data) => {
                self.modifiers_contain(self.statement_modifiers(id), SyntaxKind::ExportKeyword)
                    || data.module_reference.is_some_and(|reference| {
                        self.arena.node(reference).kind == SyntaxKind::ExternalModuleReference
                    })
            }
            NodeData::ImportDeclaration(_)
            | NodeData::ExportAssignment(_)
            | NodeData::ExportDeclaration(_) => true,
            _ => self.modifiers_contain(self.statement_modifiers(id), SyntaxKind::ExportKeyword),
        }
    }

    /// tsc-port: walkTreeForJSXTags @6.0.3
    /// tsc-hash: 347744b0815a115d63ac89b0d5ff206588dae8ca645d77579b6cb8994a89097a
    /// tsc-span: _tsc.js:17963-17966
    fn jsx_external_module_indicator(&self, statements: crate::NodeArrayId) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = self
            .arena
            .node_array(statements)
            .nodes
            .iter()
            .rev()
            .copied()
            .collect();
        while let Some(id) = stack.pop() {
            let node = self.arena.node(id);
            if matches!(
                node.kind,
                SyntaxKind::JsxOpeningElement
                    | SyntaxKind::JsxSelfClosingElement
                    | SyntaxKind::JsxFragment
            ) {
                return Some(id);
            }
            let mut children = Vec::new();
            for_each_child(&self.arena, node, |child| {
                children.push(child);
                false
            });
            stack.extend(children.into_iter().rev());
        }
        None
    }

    fn statement_modifiers(&self, id: NodeId) -> Option<crate::NodeArrayId> {
        match &self.arena.node(id).data() {
            NodeData::FunctionDeclaration(data) => data.modifiers,
            NodeData::ClassDeclaration(data) => data.modifiers,
            NodeData::VariableStatement(data) => data.modifiers,
            NodeData::InterfaceDeclaration(data) => data.modifiers,
            NodeData::TypeAliasDeclaration(data) => data.modifiers,
            NodeData::EnumDeclaration(data) => data.modifiers,
            NodeData::ModuleDeclaration(data) => data.modifiers,
            NodeData::ImportEqualsDeclaration(data) => data.modifiers,
            NodeData::MissingDeclaration(data) => data.modifiers,
            NodeData::NamespaceExportDeclaration(data) => data.modifiers,
            _ => None,
        }
    }

    /// tsc walkTreeForImportMeta / isImportMeta.
    fn walk_tree_for_import_meta(&self, id: NodeId) -> Option<NodeId> {
        // Explicit stack: deep trees overflow a recursive walk.
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            let node = self.arena.node(id);
            if node.kind == SyntaxKind::MetaProperty {
                let is_import_meta = match &node.data() {
                    NodeData::MetaProperty(data) => {
                        data.keyword_token == SyntaxKind::ImportKeyword
                            && data.name.is_some_and(|name| {
                                matches!(&self.arena.node(name).data(), NodeData::Identifier(data) if data.escaped_text == "meta")
                            })
                    }
                    _ => false,
                };
                if is_import_meta {
                    return Some(id);
                }
            }
            let mut children = Vec::new();
            for_each_child(&self.arena, node, |child| {
                children.push(child);
                false
            });
            for child in children.into_iter().rev() {
                stack.push(child);
            }
        }
        None
    }

    /// tsgo parseToplevelStatement (parser.go:499): a top-level statement
    /// that created an `await` identifier, outside the constructs that
    /// restore the flag and outside an Await context, joins a span of
    /// statements that a module reparses in the Await context. `index` is
    /// the statement's place in the list.
    fn parse_toplevel_statement(&mut self, index: usize) -> NodeId {
        self.statement_has_await_identifier = false;
        let statement = self.parse_source_element();
        if self.statement_has_await_identifier
            && !NodeFlags::from_bits(self.arena.node(statement).flags)
                .contains(NodeFlags::AWAIT_CONTEXT)
        {
            match self.possible_await_spans.last_mut() {
                Some(end) if *end == index => *end = index + 1,
                _ => self.possible_await_spans.extend([index, index + 1]),
            }
        }
        statement
    }

    fn parse_source_element(&mut self) -> NodeId {
        let saved = self.recovery_statement_start.replace(self.node_pos());
        let node = self.parse_statement();
        self.recovery_statement_start = saved;
        node
    }

    /// Keep the same diagnostic slice as reparseTopLevelAwait, carrying its
    /// origins and remapping event indices. Suppressed/silent events use the
    /// producing source element instead of a possibly adjacent error span.
    fn retain_reparse_recovery(
        &mut self,
        diagnostics: &DiagnosticList,
        recovery: &ParseRecovery,
        positions: std::ops::Range<u32>,
    ) {
        let diag_start = diagnostics
            .iter()
            .position(|diagnostic| {
                diagnostic
                    .start
                    .is_some_and(|start| start >= positions.start)
            })
            .unwrap_or(diagnostics.len());
        let diag_end = diagnostics[diag_start..]
            .iter()
            .position(|diagnostic| diagnostic.start.is_some_and(|start| start >= positions.end))
            .map_or(diagnostics.len(), |offset| diag_start + offset);
        let new_start = self.parse_diagnostics.len();
        self.parse_diagnostics
            .extend_from_slice(&diagnostics[diag_start..diag_end]);
        self.parse_recovery
            .diagnostic_origins
            .extend_from_slice(&recovery.diagnostic_origins[diag_start..diag_end]);
        for event in &recovery.events {
            let mut retained = *event;
            if let Some(index) = event.diagnostic_index {
                if !(diag_start..diag_end).contains(&index) {
                    continue;
                }
                retained.diagnostic_index = Some(new_start + index - diag_start);
            } else if !positions.contains(&event.reparse_start) {
                continue;
            }
            self.parse_recovery.events.push(retained);
        }
        self.parse_recovery.actions.extend(
            recovery
                .actions
                .iter()
                .copied()
                .filter(|action| positions.contains(&action.owner_start())),
        );
    }

    /// tsgo reparseTopLevelAwait (parser.go:516): each span of statements
    /// that created an `await` identifier is parsed again from its first
    /// statement in the Await context; the statements between the spans are
    /// kept, with their parse diagnostics, and the reparse's diagnostics
    /// replace those of the reparsed range. A reparsed statement that ends
    /// beyond the span's last statement continues into the next span.
    fn reparse_top_level_await(&mut self, statements_id: crate::NodeArrayId) -> crate::NodeArrayId {
        let (old_statements, array_pos, array_end) = {
            let array = self.arena.node_array(statements_id);
            (array.nodes.to_vec(), array.pos as usize, array.end as usize)
        };
        let spans = std::mem::take(&mut self.possible_await_spans);
        debug_assert!(
            spans.len().is_multiple_of(2),
            "possible await spans come in pairs"
        );
        let saved_diagnostics = std::mem::take(&mut self.parse_diagnostics);
        let saved_recovery = std::mem::take(&mut self.parse_recovery);
        let mark = self.start_node_list();

        let mut after_await_statement = 0;
        let mut i = 0;
        while i < spans.len() {
            let next_await_statement = spans[i];
            // Keep the statements before the span, with their diagnostics.
            self.node_stack
                .extend_from_slice(&old_statements[after_await_statement..next_await_statement]);
            let prev_pos =
                self.to_utf16(self.arena.node(old_statements[after_await_statement]).pos as usize);
            let next_pos =
                self.to_utf16(self.arena.node(old_statements[next_await_statement]).pos as usize);
            self.retain_reparse_recovery(&saved_diagnostics, &saved_recovery, prev_pos..next_pos);

            // Re-parse in the Await context (diagnostics kept, scanner state
            // restored afterwards).
            let scanner_state = self.scanner.save();
            let saved_context_flags = self.context_flags;
            self.context_flags =
                NodeFlags::from_bits(self.context_flags.bits() | NodeFlags::AWAIT_CONTEXT.bits());
            self.scanner.reset_token_state(
                self.arena.node(old_statements[next_await_statement]).pos as usize,
            );
            self.next_token();
            after_await_statement = spans[i + 1];
            while self.token() != SyntaxKind::EndOfFileToken {
                let start_pos = self.scanner.full_start_pos();
                let statement = self.parse_source_element();
                self.node_stack.push(statement);
                if start_pos == self.scanner.full_start_pos() {
                    self.record_token_skip(ParseTokenSkipSite::TopLevelAwaitReparse);
                    self.next_token();
                }
                if after_await_statement < old_statements.len() {
                    let last_await_end = self
                        .arena
                        .node(old_statements[after_await_statement - 1])
                        .end;
                    let statement_end = self.arena.node(statement).end;
                    if statement_end == last_await_end {
                        // Done reparsing this span.
                        break;
                    }
                    if statement_end > last_await_end {
                        // The statement ate into the next one: continue
                        // through the next span.
                        i += 2;
                        after_await_statement = if i < spans.len() {
                            spans[i + 1]
                        } else {
                            old_statements.len()
                        };
                    }
                }
            }
            self.parse_recovery
                .actions
                .push(ParseRecoveryAction::Reparsed {
                    start: next_pos,
                    end: self.to_utf16(self.scanner.full_start_pos()),
                });
            self.context_flags = saved_context_flags;
            self.scanner.restore(scanner_state);
            i += 2;
        }
        // Keep the statements after the last span, with their diagnostics.
        if after_await_statement < old_statements.len() {
            self.node_stack
                .extend_from_slice(&old_statements[after_await_statement..]);
            let prev_pos =
                self.to_utf16(self.arena.node(old_statements[after_await_statement]).pos as usize);
            self.retain_reparse_recovery(&saved_diagnostics, &saved_recovery, prev_pos..u32::MAX);
        }

        self.finish_node_list(
            mark,
            array_pos,
            array_end,
            false,
            crate::NodeArrayRole::Children,
        )
    }

    /// The parser's finish of a node built from `data`. This path, down to
    /// the record's encoding, is always inlined: at each call site the
    /// payload's variant is known, so the child walk and the encoding fold
    /// to that variant's arm (no jump on the variant, no call chain).
    #[inline(always)]
    fn finish_node_data(&mut self, data: NodeData, pos: usize) -> NodeId {
        self.finish_node_with_flags(data, pos, NodeFlags::NONE)
    }

    #[inline(always)]
    fn finish_node_with_flags(&mut self, data: NodeData, pos: usize, flags: NodeFlags) -> NodeId {
        let end = self.scanner.full_start_pos();
        self.alloc_and_finish(data, pos, end, flags)
    }

    /// tsgo finishNode for a node made from `data`: its children get it as
    /// their parent straight from the payload, before the payload is encoded
    /// into the record (no decode of the record, no second pass).
    #[inline(always)]
    pub(crate) fn alloc_and_finish(
        &mut self,
        mut data: NodeData,
        pos: usize,
        end: usize,
        flags: NodeFlags,
    ) -> NodeId {
        let kind = data.kind();
        // A token (identifiers and literals included) has no children.
        if kind.is_some_and(|kind| kind.value() > SyntaxKind::LastToken.value()) {
            let parent = self.arena.next_node_id();
            self.arena.attach_children_of_data(parent, &mut data);
        }
        // In a JavaScript file an assignment or a call may declare (`this.x =
        // …`, `module.exports = …`, `Object.defineProperty(exports, …)`): one
        // more symbol for the arena's symbol bound.
        if matches!(
            kind,
            Some(SyntaxKind::BinaryExpression | SyntaxKind::CallExpression)
        ) {
            self.arena.add_symbol_bound(u32::from(self.javascript_file));
        }
        // The payload constructor already has the final range and kind.
        // Write finishNode's flags with the header instead of resolving the
        // new identity and writing the header a second time.
        let mut flags = flags | self.context_flags;
        if self.parse_error_before_next_finished_node {
            flags |= NodeFlags::THIS_NODE_HAS_ERROR;
        }
        let id = self.arena.alloc_node(data, pos, end, flags);
        // The payload's children are the stored record's forEachChild children.
        #[cfg(debug_assertions)]
        for_each_child(&self.arena, self.arena.node(id), |child| {
            assert_eq!(
                self.arena.node(child).parent,
                Some(id),
                "a child of {:?} is not attached from its payload",
                self.arena.node(id).kind
            );
            false
        });
        if self.parse_error_before_next_finished_node {
            self.parse_error_before_next_finished_node = false;
            self.error_nodes.push(id);
        }
        // At each typed call site kind is constant, so an ineligible host
        // needs neither the position-table lookup nor a record lookup.
        if kind.is_some_and(parser_calls_with_jsdoc_for_kind)
            && !flags.contains(NodeFlags::JS_DOC)
            && self.has_jsdoc_comments
            && self.jsdoc_positions.contains(&pos)
        {
            self.jsdoc_candidates.push(id);
        }
        id
    }

    fn reachable_node_mask_before_root(
        &self,
        statements: crate::NodeArrayId,
        end_of_file_token: NodeId,
    ) -> Vec<bool> {
        let mut stack = self.arena.node_array(statements).nodes.to_vec();
        stack.push(end_of_file_token);
        let mut seen = vec![false; self.arena.len()];
        while let Some(node) = stack.pop() {
            let index = (node.index() - self.arena.node_base()) as usize;
            if seen[index] {
                continue;
            }
            seen[index] = true;
            for_each_child(&self.arena, self.arena.node(node), |child| {
                stack.push(child);
                false
            });
        }
        seen
    }

    /// tsc withJSDoc/JSDocParser.parseJSDocComment. This materializes the
    /// complete attached JSDoc AST (comments, tags, names, and JSDoc types)
    /// for every source-parser host that participates in withJSDoc. Hosts
    /// are captured as parser nodes finish, so the ordinary path does not
    /// walk the tree a second time. The rare top-level-await reparse filters
    /// discarded candidates against the final tree. Identical trivia starts
    /// are cached, and later compiler phases consume the arena graph without
    /// rescanning source comments.
    fn materialize_jsdoc_attachments(
        &mut self,
        statements: crate::NodeArrayId,
        end_of_file_token: NodeId,
        filter_reparsed_nodes: bool,
    ) -> usize {
        if !self.has_jsdoc_comments {
            debug_assert!(self.jsdoc_candidates.is_empty());
            return 0;
        }
        let mut lazy_nodes = 0;
        let mut hosts = std::mem::take(&mut self.jsdoc_candidates);
        if filter_reparsed_nodes {
            let reachable = self.reachable_node_mask_before_root(statements, end_of_file_token);
            hosts.retain(|host| {
                let index = (host.index() - self.arena.node_base()) as usize;
                reachable.get(index).copied().unwrap_or(false)
            });
        }
        let mut range_cache =
            rustc_hash::FxHashMap::<(SyntaxKind, usize), Vec<(usize, usize)>>::default();
        for host in hosts {
            let (kind, pos, end, flags) = {
                let node = self.arena.node(host);
                (
                    node.kind,
                    node.pos as usize,
                    node.end as usize,
                    NodeFlags::from_bits(node.flags),
                )
            };
            if !can_have_jsdoc(kind) || kind == SyntaxKind::Identifier {
                continue;
            }
            if kind == SyntaxKind::ExpressionStatement
                && self
                    .source_text
                    .as_bytes()
                    .get(crate::skip_trivia(self.source_text, pos))
                    == Some(&b'(')
            {
                // parseExpressionOrLabeledStatement explicitly clears its
                // hasJSDoc bit when the expression began with `(`.
                continue;
            }
            // Read where the cache keeps them: the cache is this loop's own.
            let ranges: &[(usize, usize)] = range_cache
                .entry((kind, pos))
                .or_insert_with(|| jsdoc_comment_ranges(self.source_text, kind, pos));
            let mark = self.start_node_list();
            let mut deprecated = false;
            let javascript = self.javascript_file;
            let eager = javascript
                || ranges.iter().any(|&(start, end)| {
                    comment_has_jsdoc_tag(
                        &self.source_text[start..end],
                        &["see", "link", "linkcode", "linkplain"],
                    )
                });
            for &(start, comment_end) in ranges {
                if comment_end <= end {
                    let before = self.arena.factory_node_count();
                    let parsed = jsdoc::parse_jsdoc_comment(self, start, comment_end, flags);
                    // tsgo eagerly parses TS comments with @see/@link;
                    // other TS JSDoc belongs to a separate lazy factory.
                    if !eager {
                        lazy_nodes += self.arena.factory_node_count() - before;
                    }
                    self.node_stack.push(parsed.node);
                    // tsgo parses a TypeScript file's JSDoc lazily and marks
                    // a deprecated host from the scanner's text scan of the
                    // comment (a `@deprecated` followed by whitespace, `}`,
                    // `*` or the comment's end: scanner.go hasJSDocTag); a
                    // JavaScript file's eager parse marks any `@deprecated`.
                    deprecated |= if javascript {
                        parsed.deprecated
                    } else {
                        comment_has_deprecated_tag(&self.source_text[start..comment_end])
                    };
                }
            }
            if self.node_stack.len() == mark {
                self.truncate_node_list(mark);
                continue;
            }
            let array_start = self.arena.node(self.node_stack[mark]).pos as usize;
            let array_end = self
                .arena
                .node(
                    *self.node_stack[mark..]
                        .last()
                        .expect("non-empty JSDoc list"),
                )
                .end as usize;
            let js_doc = self.finish_node_list(
                mark,
                array_start,
                array_end,
                false,
                crate::NodeArrayRole::Children,
            );
            self.arena.set_js_doc(host, js_doc);
            self.arena.attach_js_doc(host);
            if deprecated {
                self.arena.node_mut_preserving_kind(host).flags |= NodeFlags::DEPRECATED.bits();
            }
        }
        lazy_nodes
    }

    fn jsdoc_flags(&self) -> NodeFlags {
        (self.context_flags & NodeFlags::CONTEXT_FLAGS) | NodeFlags::JS_DOC
    }

    fn finish(
        mut self,
        statements: crate::NodeArrayId,
        end_of_file_token: NodeId,
        process_pragmas: bool,
    ) -> FinishedParse {
        debug_assert!(self.node_stack.is_empty());
        debug_assert!(self.jsdoc_tags.is_empty());
        #[cfg(debug_assertions)]
        debug_assert!(self.node_list_marks.is_empty());
        let eof_end = self.arena.node(end_of_file_token).end as usize;
        // tsc createSourceFile2 (29214) passes sourceFlags: the root
        // carries Ambient/JavaScriptFile like every other node (the
        // binder's setExportContextFlag reads the root's Ambient).
        let root = self.arena.alloc_node(
            NodeData::SourceFile(SourceFileData {
                statements: Some(statements),
                end_of_file_token: Some(end_of_file_token),
            }),
            0,
            eof_end,
            self.source_flags,
        );
        self.arena.finalize_tree(root, &self.error_nodes);

        // M8-P01: parseSourceFile runs pragma processing after building the
        // SourceFile and appends its diagnostics to the syntactic bucket;
        // parseJsonText deliberately skips that step.
        let directives = if process_pragmas {
            self.process_leading_reference_directives()
        } else {
            ProcessedReferenceDirectives {
                paths: Vec::new(),
                types: Vec::new(),
                libs: Vec::new(),
                amd_dependencies: Vec::new(),
                module_name: None,
                has_jsx_import_source_pragma: false,
                jsx_import_source_pragma: None,
                has_jsx_runtime_pragma: false,
                jsx_runtime_pragma: None,
            }
        };

        // tsc parseSourceFileWorker: sourceFile.commentDirectives =
        // scanner.getCommentDirectives().
        let comment_directives = if process_pragmas {
            self.scanner.take_comment_directives()
        } else {
            Vec::new()
        };
        FinishedParse {
            file_name: self.file_name,
            language_variant: self.language_variant,
            is_declaration_file: self.is_declaration_file,
            arena: self.arena,
            root,
            parse_diagnostics: self.parse_diagnostics,
            parse_recovery: self.parse_recovery,
            js_doc_diagnostics: self.js_doc_diagnostics,
            referenced_files: directives.paths,
            type_reference_directives: directives.types,
            lib_reference_directives: directives.libs,
            amd_dependencies: directives.amd_dependencies,
            module_name: directives.module_name,
            has_jsx_import_source_pragma: directives.has_jsx_import_source_pragma,
            jsx_import_source_pragma: directives.jsx_import_source_pragma,
            has_jsx_runtime_pragma: directives.has_jsx_runtime_pragma,
            jsx_runtime_pragma: directives.jsx_runtime_pragma,
            comment_directives,
            incremental_stats: self.incremental_stats,
        }
    }

    fn process_leading_reference_directives(&mut self) -> ProcessedReferenceDirectives {
        let directives = leading_reference_directives(self.source_text);
        for (start, length, message) in directives.errors {
            self.push_parse_diagnostic(
                start,
                length,
                message,
                Vec::new(),
                ParseDiagnosticOrigin::ReferenceDirective,
            );
        }
        let paths = directives
            .paths
            .into_iter()
            .map(|reference| crate::FileReference {
                file_name: reference.file_name.into(),
                pos: self.to_utf16(reference.start),
                end: self.to_utf16(reference.end),
                preserve: reference.preserve,
            })
            .collect();
        let types = directives
            .types
            .into_iter()
            .map(|directive| TypeReferenceDirective {
                file_name: directive.reference.file_name.into(),
                pos: self.to_utf16(directive.reference.start),
                end: self.to_utf16(directive.reference.end),
                resolution_mode: directive.resolution_mode,
                preserve: directive.reference.preserve,
            })
            .collect();
        let libs = directives
            .libs
            .into_iter()
            .map(|reference| crate::FileReference {
                file_name: reference.file_name.into(),
                pos: self.to_utf16(reference.start),
                end: self.to_utf16(reference.end),
                preserve: reference.preserve,
            })
            .collect();
        ProcessedReferenceDirectives {
            paths,
            types,
            libs,
            amd_dependencies: directives.amd_dependencies,
            module_name: directives.module_name,
            has_jsx_import_source_pragma: directives.has_jsx_import_source_pragma,
            jsx_import_source_pragma: directives.jsx_import_source_pragma,
            has_jsx_runtime_pragma: directives.has_jsx_runtime_pragma,
            jsx_runtime_pragma: directives.jsx_runtime_pragma,
        }
    }

    fn finish_node_at(&mut self, id: NodeId, pos: usize, end: usize) -> NodeId {
        let kind = self.finish_node_fields(id, pos, end);
        // A token (identifiers and literals included) has no children.
        if kind.value() > SyntaxKind::LastToken.value() {
            self.attach_children(id);
        }
        id
    }

    /// finishNode's own part: the position, the context flags, the error
    /// mark and the JSDoc candidacy. Returns the node's kind.
    #[inline]
    fn finish_node_fields(&mut self, id: NodeId, pos: usize, end: usize) -> SyntaxKind {
        let (is_jsdoc_candidate, kind) = {
            let node = self.arena.node_mut_preserving_kind(id);
            node.pos = pos as u32;
            node.end = end as u32;
            // finishNode preserves every current parser context flag,
            // including JsonFile, which is outside NodeFlags.ContextFlags.
            node.flags |= self.context_flags.bits();
            if self.parse_error_before_next_finished_node {
                self.parse_error_before_next_finished_node = false;
                node.flags |= NodeFlags::THIS_NODE_HAS_ERROR.bits();
                self.error_nodes.push(id);
            }
            (
                self.has_jsdoc_comments
                    && self.jsdoc_positions.contains(&pos)
                    && !NodeFlags::from_bits(node.flags).contains(NodeFlags::JS_DOC)
                    && parser_calls_with_jsdoc_for_kind(node.kind),
                node.kind,
            )
        };
        if is_jsdoc_candidate {
            self.jsdoc_candidates.push(id);
        }
        kind
    }

    /// tsgo finishNode: the node's children get it as their parent.
    fn attach_children(&mut self, id: NodeId) {
        let mut scratch = std::mem::take(&mut self.child_scratch);
        self.arena.attach_children(id, &mut scratch);
        self.child_scratch = scratch;
    }

    fn push_parse_diagnostic(
        &mut self,
        start: usize,
        length: usize,
        message: &'static DiagnosticMessage,
        args: Vec<JsString>,
        origin: ParseDiagnosticOrigin,
    ) {
        let _ = self.push_parse_diagnostic_with_index(start, length, message, args, origin);
    }

    fn push_parse_diagnostic_with_index(
        &mut self,
        start: usize,
        length: usize,
        message: &'static DiagnosticMessage,
        args: Vec<JsString>,
        origin: ParseDiagnosticOrigin,
    ) -> Option<usize> {
        self.push_parse_diagnostic_with_event(start, length, message, args, origin)
            .0
    }

    fn push_parse_diagnostic_with_event(
        &mut self,
        start: usize,
        length: usize,
        message: &'static DiagnosticMessage,
        args: Vec<JsString>,
        origin: ParseDiagnosticOrigin,
    ) -> (Option<usize>, usize) {
        self.record_parse_diagnostic(start, length, message, args, origin, true)
    }

    /// One parse diagnostic and its recovery event. With `one_per_position`
    /// (tsgo parseErrorAtPosition) a diagnostic at the start of the previous
    /// one is dropped.
    fn record_parse_diagnostic(
        &mut self,
        start: usize,
        length: usize,
        message: &'static DiagnosticMessage,
        args: Vec<JsString>,
        origin: ParseDiagnosticOrigin,
        one_per_position: bool,
    ) -> (Option<usize>, usize) {
        let start_utf16 = self.to_utf16(start);
        let end_utf16 = self.to_utf16(start.saturating_add(length));
        let diagnostic_index = if !one_per_position
            || self
                .parse_diagnostics
                .last()
                .is_none_or(|last| last.start != Some(start_utf16))
        {
            self.parse_diagnostics.push(Diagnostic::new_js(
                Some(self.file_name.clone()),
                Some(start_utf16),
                Some(end_utf16.saturating_sub(start_utf16)),
                MessageChain::new_js(message, &args),
            ));
            self.parse_recovery.diagnostic_origins.push(origin);
            Some(self.parse_diagnostics.len() - 1)
        } else {
            None
        };
        let event_index = self.parse_recovery.events.len();
        self.parse_recovery.events.push(ParseRecoveryEvent {
            kind: ParseRecoveryKind::Diagnostic(origin),
            start: start_utf16,
            length: end_utf16.saturating_sub(start_utf16),
            full_start: self.to_utf16(self.scanner.full_start_pos()),
            diagnostic_index,
            missing_node: None,
            reparse_start: self.to_utf16(match origin {
                ParseDiagnosticOrigin::ScannerToken(_) => self.scanner.token_start(),
                ParseDiagnosticOrigin::Parser => self.recovery_statement_start.unwrap_or(start),
                ParseDiagnosticOrigin::ScannerTrivia(_)
                | ParseDiagnosticOrigin::ReferenceDirective
                | ParseDiagnosticOrigin::Deprecation
                | ParseDiagnosticOrigin::Reparse
                | ParseDiagnosticOrigin::Grammar => start,
            }),
        });
        (diagnostic_index, event_index)
    }

    fn to_utf16(&self, byte_offset: usize) -> u32 {
        let byte_offset = byte_offset.min(self.positions.byte_len() as usize) as u32;
        self.positions
            .byte_to_utf16(byte_offset)
            .expect("parser offsets are UTF-8 scalar boundaries")
    }
}

#[cfg(test)]
fn parse_source_file(
    file_name: JsString,
    text: String,
    options: ParseOptions,
    cursor: Option<&SyntaxCursor>,
) -> SourceFile {
    parse_source_file_from_snapshot(
        file_name,
        TextSnapshot::new(text, tsc_diagnostics::DocumentVersion::default()),
        options,
        cursor,
    )
}

/// Validate the complete entity-name grammar with the normal JS scanner.
/// Retaining parser errors rejects malformed escapes and unterminated comments.
///
/// tsc-port: parseIsolatedEntityName2 @6.0.3
/// tsc-hash: 38241864551c9c11c2146069951211d38747175eeb21a3c2f780d2e2bd720c6e
/// tsc-span: _tsc.js:29042-29060
/// Reference detail: parseIsolatedEntityName2 (validity projection) @6.0.3
pub fn is_entity_name_text(text: &str) -> bool {
    parse_entity_name_components(text.into()).is_some()
}

/// Parse the identifier values of an isolated qualified name. Comments and
/// escapes are consumed by the same grammar used for option validation.
/// Only identifier values leave this function; arbitrary units in comments
/// never become part of a returned name.
pub fn parse_entity_name_components(text: tsc_diagnostics::JsStr<'_>) -> Option<Vec<String>> {
    let text = entity_name_scalar_input(text)?;
    let mut parser = Parser::new_with_positions(
        JsString::new(),
        &text,
        Arc::new(PositionIndex::new_static(&text)),
        LanguageVariant::Standard,
        true,
    );
    parser.next_token();
    let entity = parser.parse_entity_name(true, false, None);
    if parser.token() != SyntaxKind::EndOfFileToken || !parser.parse_diagnostics.is_empty() {
        return None;
    }
    fn collect(arena: &NodeArena, node: NodeId, parts: &mut Vec<String>) -> Option<()> {
        match &arena.node(node).data() {
            NodeData::Identifier(data) => parts.push(data.text().to_owned()),
            NodeData::QualifiedName(data) => {
                collect(arena, data.left?, parts)?;
                collect(arena, data.right?, parts)?;
            }
            _ => return None,
        }
        Some(())
    }
    let mut parts = Vec::new();
    collect(&parser.arena, entity, &mut parts)?;
    Some(parts)
}

/// The isolated entity-name grammar accepts comments containing arbitrary JS
/// code units, even though identifiers cannot contain unpaired surrogates.
/// Keep the caller's value unchanged: this temporary scanner input replaces
/// only unpaired units in comments with spaces. Comment delimiters and line
/// breaks are scalar characters and remain exact. An unpaired unit outside
/// a comment cannot occur in a valid entity name, so it fails the predicate.
/// The normal parser still validates escapes, qualification, and unfinished
/// comments; no projected text is returned as a name or diagnostic value.
pub fn is_entity_name_js_text(text: tsc_diagnostics::JsStr<'_>) -> bool {
    parse_entity_name_components(text).is_some()
}

fn entity_name_scalar_input(text: tsc_diagnostics::JsStr<'_>) -> Option<std::borrow::Cow<'_, str>> {
    if let Some(text) = text.as_str() {
        return Some(std::borrow::Cow::Borrowed(text));
    }
    #[derive(Clone, Copy)]
    enum Comment {
        None,
        Line,
        Block,
    }
    let mut comment = Comment::None;
    let mut chars = char::decode_utf16(text.code_units()).peekable();
    let mut scalar = String::with_capacity(text.as_bytes().len());
    while let Some(ch) = chars.next() {
        let ch = match ch {
            Ok(ch) => ch,
            Err(_) if !matches!(comment, Comment::None) => ' ',
            Err(_) => return None,
        };
        scalar.push(ch);
        match comment {
            Comment::None if ch == '/' => {
                comment = match chars.peek() {
                    Some(Ok('/')) => Comment::Line,
                    Some(Ok('*')) => Comment::Block,
                    _ => continue,
                };
                scalar.push(
                    chars
                        .next()
                        .expect("peeked comment delimiter")
                        .expect("ASCII delimiter"),
                );
            }
            Comment::Line if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') => {
                comment = Comment::None;
            }
            Comment::Block if ch == '*' && matches!(chars.peek(), Some(Ok('/'))) => {
                chars.next();
                scalar.push('/');
                comment = Comment::None;
            }
            _ => {}
        }
    }
    Some(std::borrow::Cow::Owned(scalar))
}

pub fn parse_source_file_from_snapshot(
    file_name: JsString,
    snapshot: Arc<TextSnapshot>,
    options: ParseOptions,
    cursor: Option<&SyntaxCursor>,
) -> SourceFile {
    parse_source_file_from_snapshot_worker(
        file_name,
        snapshot,
        options,
        cursor,
        IncrementalParseOptions::default(),
    )
    .0
}

pub(crate) fn parse_source_file_from_snapshot_incrementally(
    file_name: JsString,
    snapshot: Arc<TextSnapshot>,
    options: ParseOptions,
    cursor: &SyntaxCursor,
    incremental_options: IncrementalParseOptions,
) -> (SourceFile, IncrementalParseStats) {
    parse_source_file_from_snapshot_worker(
        file_name,
        snapshot,
        options,
        Some(cursor),
        incremental_options,
    )
}

fn parse_source_file_from_snapshot_worker(
    file_name: JsString,
    snapshot: Arc<TextSnapshot>,
    options: ParseOptions,
    cursor: Option<&SyntaxCursor>,
    incremental_options: IncrementalParseOptions,
) -> (SourceFile, IncrementalParseStats) {
    let text = snapshot.text();
    let mut parser = Parser::new_with_positions(
        file_name,
        text,
        snapshot.shared_positions(),
        options.language_variant(),
        options.javascript_file(),
    );
    parser.syntax_cursor = cursor.cloned();
    parser.incremental_options = incremental_options;
    parser
        .scanner
        .set_jsdoc_parsing_mode(options.js_doc_parsing_mode, !options.javascript_file());
    if options.node_id_base != 0 || options.node_array_id_base != 0 {
        debug_assert!(parser.arena.is_empty());
        parser.arena = NodeArena::with_bases(options.node_id_base, options.node_array_id_base);
    }
    parser.arena.reserve_for_text(text.len());
    parser.next_token();
    // tsgo parseListIndex(PCSourceElements, parseToplevelStatement): each
    // statement knows its place in the list.
    let list_start = parser.node_stack.len();
    let mut statements =
        parser.parse_list_with_module_candidates(ParsingContext::SourceElements, true, |parser| {
            let index = parser.node_stack.len() - list_start;
            Some(parser.parse_toplevel_statement(index))
        });
    debug_assert_eq!(parser.token(), SyntaxKind::EndOfFileToken);
    let end_of_file_token = parser.parse_token_node();

    // tsc createSourceFile2: a module whose statements possibly contain
    // top-level await re-parses those statements in the Await context.
    let force_external_module = !parser.is_declaration_file && options.force_external_module;
    let detects_jsx_module = !parser.is_declaration_file && options.detect_external_module_from_jsx;
    let can_reparse = !parser.is_declaration_file && !parser.possible_await_spans.is_empty();
    let detect = |parser: &Parser<'_>, statements| {
        parser
            .is_file_probably_external_module(statements)
            .or_else(|| {
                detects_jsx_module
                    .then(|| parser.jsx_external_module_indicator(statements))
                    .flatten()
            })
    };
    // A forced reparse needs the indicator only for the replacement tree.
    let indicator = if can_reparse && force_external_module {
        None
    } else {
        detect(&parser, statements)
    };
    let reparse_top_level_await = can_reparse && (force_external_module || indicator.is_some());
    let detected_external_module_indicator = if reparse_top_level_await {
        statements = parser.reparse_top_level_await(statements);
        detect(&parser, statements)
    } else {
        // Only a reparse decision reuses this answer. In instrumented builds
        // a name comparison records a text read, so do not replay it there.
        if can_reparse && !tsc_types::perf::enabled() {
            debug_assert_eq!(indicator, detect(&parser, statements));
        }
        indicator
    };

    // tsgo allocates the original SourceFile before reparsing top-level await
    // and another afterwards. This parser allocates only the final root.
    let roots = 1 + usize::from(reparse_top_level_await);
    let lazy_nodes = parser.materialize_jsdoc_attachments(
        statements,
        end_of_file_token,
        reparse_top_level_await,
    );
    let parse_nodes = parser.arena.factory_node_count() + roots - lazy_nodes;
    parser.arena.set_parse_node_count(parse_nodes);
    let finished = parser.finish(statements, end_of_file_token, true);
    let external_module_indicator = detected_external_module_indicator
        .or_else(|| force_external_module.then_some(finished.root));
    let incremental_stats = finished.incremental_stats;
    let source = SourceFile {
        file_name: finished.file_name,
        snapshot: crate::SourceSnapshot::new(snapshot),
        language_variant: finished.language_variant,
        script_kind: options.script_kind,
        is_declaration_file: finished.is_declaration_file,
        js_doc_parsing_mode: options.js_doc_parsing_mode,
        arena: finished.arena,
        root: finished.root,
        external_module_indicator,
        external_module_indicator_options: crate::ExternalModuleIndicatorOptions {
            jsx: detects_jsx_module,
            force: force_external_module,
        },
        parse_diagnostics: finished.parse_diagnostics,
        parse_recovery: finished.parse_recovery,
        js_doc_diagnostics: finished.js_doc_diagnostics,
        referenced_files: finished.referenced_files,
        type_reference_directives: finished.type_reference_directives,
        lib_reference_directives: finished.lib_reference_directives,
        amd_dependencies: finished.amd_dependencies,
        module_name: finished.module_name.map(Into::into),
        renamed_dependencies: Vec::new(),
        diagnostic_directives: Vec::new(),
        span_map: None,
        content_mapper: None,
        has_jsx_import_source_pragma: finished.has_jsx_import_source_pragma,
        jsx_import_source_pragma: finished.jsx_import_source_pragma,
        has_jsx_runtime_pragma: finished.has_jsx_runtime_pragma,
        jsx_runtime_pragma: finished.jsx_runtime_pragma,
        comment_directives: finished.comment_directives,
        jsdoc_hosted: crate::JsDocHostedCell::default(),
        name_table: crate::NameTableCell::default(),
    };
    (source, incremental_stats)
}

/// tsc Parser.parseJsonText, including the JSON/JavaScript context flags.
#[cfg(test)]
fn parse_json_text(file_name: JsString, text: String) -> SourceFile {
    parse_json_text_from_snapshot(
        file_name,
        TextSnapshot::new(text, tsc_diagnostics::DocumentVersion::default()),
    )
}

pub fn parse_json_text_from_snapshot(
    file_name: JsString,
    snapshot: Arc<TextSnapshot>,
) -> SourceFile {
    parse_json_text_from_snapshot_with_bases(file_name, snapshot, 0, 0)
}

pub fn parse_json_text_from_snapshot_with_bases(
    file_name: JsString,
    snapshot: Arc<TextSnapshot>,
    node_id_base: u32,
    node_array_id_base: u32,
) -> SourceFile {
    parse_json_text_with_options(file_name, snapshot, node_id_base, node_array_id_base, false)
}

/// A JSON source file of a Program (`resolveJsonModule`) or a configuration
/// file, whose value tsgo validates as it parses (parser/parser.go:218-221).
pub fn parse_json_source_text_from_snapshot_with_bases(
    file_name: JsString,
    snapshot: Arc<TextSnapshot>,
    node_id_base: u32,
    node_array_id_base: u32,
) -> SourceFile {
    parse_json_text_with_options(file_name, snapshot, node_id_base, node_array_id_base, true)
}

fn parse_json_text_with_options(
    file_name: JsString,
    snapshot: Arc<TextSnapshot>,
    node_id_base: u32,
    node_array_id_base: u32,
    validate_value: bool,
) -> SourceFile {
    let text = snapshot.text();
    // initializeState(JSON): getLanguageVariant gives a JSON file the JSX
    // variant, as it does JavaScript and TSX.
    let mut parser = Parser::new_with_positions(
        file_name,
        text,
        snapshot.shared_positions(),
        LanguageVariant::Jsx,
        true,
    );
    // initializeState(JSON) and parseJsonText stamp these flags on all nodes.
    parser.context_flags |= NodeFlags::JSON_FILE;
    parser.source_flags = parser.context_flags;
    if node_id_base != 0 || node_array_id_base != 0 {
        debug_assert!(parser.arena.is_empty());
        parser.arena = NodeArena::with_bases(node_id_base, node_array_id_base);
    }
    parser.next_token();
    let pos = parser.node_pos();

    let (statements, end_of_file_token) = if parser.token() == SyntaxKind::EndOfFileToken {
        let statements =
            parser
                .arena
                .alloc_array(&[], pos, pos, false, crate::NodeArrayRole::Children);
        let end_of_file_token = parser.parse_token_node();
        (statements, end_of_file_token)
    } else {
        let mark = parser.start_node_list();
        while parser.token() != SyntaxKind::EndOfFileToken {
            let expression = match parser.token() {
                SyntaxKind::OpenBracketToken => parser.parse_array_literal_expression(),
                SyntaxKind::TrueKeyword | SyntaxKind::FalseKeyword | SyntaxKind::NullKeyword => {
                    parser.parse_token_node()
                }
                SyntaxKind::MinusToken => {
                    if parser.look_ahead(|parser| {
                        parser.next_token() == SyntaxKind::NumericLiteral
                            && parser.next_token() != SyntaxKind::ColonToken
                    }) {
                        parser.parse_prefix_unary_expression()
                    } else {
                        parser.parse_object_literal_expression()
                    }
                }
                SyntaxKind::NumericLiteral
                    if parser
                        .look_ahead(|parser| parser.next_token() != SyntaxKind::ColonToken) =>
                {
                    parser.parse_numeric_literal()
                }
                SyntaxKind::StringLiteral
                    if parser
                        .look_ahead(|parser| parser.next_token() != SyntaxKind::ColonToken) =>
                {
                    parser.parse_string_literal()
                }
                _ => parser.parse_object_literal_expression(),
            };

            if parser.node_stack.len() == mark && parser.token() != SyntaxKind::EndOfFileToken {
                parser.parse_error_at_current_token(&gen::Unexpected_token, &[]);
            }
            parser.node_stack.push(expression);
        }

        let expression = if parser.node_stack.len() - mark > 1 {
            let expressions_end = parser.node_pos();
            let elements = parser.finish_node_list(
                mark,
                pos,
                expressions_end,
                false,
                crate::NodeArrayRole::Children,
            );
            parser.finish_node_data(
                NodeData::ArrayLiteralExpression(ArrayLiteralExpressionData {
                    elements: Some(elements),
                }),
                pos,
            )
        } else {
            let expression = parser.node_stack[mark];
            parser.truncate_node_list(mark);
            expression
        };
        let statement = parser.finish_node_data(
            NodeData::ExpressionStatement(ExpressionStatementData {
                expression: Some(expression),
            }),
            pos,
        );
        let statements = parser.arena.alloc_array(
            &[statement],
            pos,
            parser.node_pos(),
            false,
            crate::NodeArrayRole::Children,
        );
        let end_of_file_token =
            parser.parse_expected_token(SyntaxKind::EndOfFileToken, Some(&gen::Unexpected_token));
        if validate_value {
            parser.validate_json_value(expression);
        }
        (statements, end_of_file_token)
    };

    // Upstream Parser.parseJsonText creates a JSON SourceFile directly and
    // deliberately skips processCommentPragmas/processPragmasIntoFields.
    let finished = parser.finish(statements, end_of_file_token, false);
    SourceFile {
        file_name: finished.file_name,
        snapshot: crate::SourceSnapshot::new(snapshot),
        language_variant: finished.language_variant,
        script_kind: ScriptKind::Json,
        is_declaration_file: finished.is_declaration_file,
        js_doc_parsing_mode: JSDocParsingMode::ParseAll,
        arena: finished.arena,
        root: finished.root,
        external_module_indicator: None,
        external_module_indicator_options: crate::ExternalModuleIndicatorOptions::default(),
        parse_diagnostics: finished.parse_diagnostics,
        parse_recovery: finished.parse_recovery,
        js_doc_diagnostics: finished.js_doc_diagnostics,
        referenced_files: finished.referenced_files,
        type_reference_directives: finished.type_reference_directives,
        lib_reference_directives: finished.lib_reference_directives,
        amd_dependencies: finished.amd_dependencies,
        module_name: finished.module_name.map(Into::into),
        renamed_dependencies: Vec::new(),
        diagnostic_directives: Vec::new(),
        span_map: None,
        content_mapper: None,
        has_jsx_import_source_pragma: finished.has_jsx_import_source_pragma,
        jsx_import_source_pragma: finished.jsx_import_source_pragma,
        has_jsx_runtime_pragma: finished.has_jsx_runtime_pragma,
        jsx_runtime_pragma: finished.jsx_runtime_pragma,
        comment_directives: finished.comment_directives,
        jsdoc_hosted: crate::JsDocHostedCell::default(),
        name_table: crate::NameTableCell::default(),
    }
}

impl Parser<'_> {
    /// tsgo validateJsonValue (parser/parser.go:233-261): a JSON value is a
    /// keyword literal, a number, a double-quoted string, a negated number,
    /// an object literal or an array literal.
    fn validate_json_value(&mut self, value: NodeId) {
        match self.arena.node(value).kind {
            SyntaxKind::TrueKeyword
            | SyntaxKind::FalseKeyword
            | SyntaxKind::NullKeyword
            | SyntaxKind::NumericLiteral => return,
            SyntaxKind::StringLiteral => {
                if !self.is_double_quoted_json_string(value) {
                    self.json_error_at_node(
                        value,
                        &gen::String_literal_with_double_quotes_expected,
                    );
                }
                return;
            }
            SyntaxKind::PrefixUnaryExpression => {
                if let NodeData::PrefixUnaryExpression(data) = &self.arena.node(value).data() {
                    if data.operator == SyntaxKind::MinusToken
                        && data.operand.is_some_and(|operand| {
                            self.arena.node(operand).kind == SyntaxKind::NumericLiteral
                        })
                    {
                        return;
                    }
                }
            }
            SyntaxKind::ObjectLiteralExpression => {
                self.validate_json_object_literal(value);
                return;
            }
            SyntaxKind::ArrayLiteralExpression => {
                let elements = match &self.arena.node(value).data() {
                    NodeData::ArrayLiteralExpression(data) => data.elements,
                    _ => None,
                };
                if let Some(elements) = elements {
                    let elements = self.arena.node_array(elements).nodes.to_vec();
                    for element in elements {
                        self.validate_json_value(element);
                    }
                }
                return;
            }
            _ => {}
        }
        self.json_error_at_node(
            value,
            &gen::Property_value_can_only_be_string_literal_numeric_literal_true_false_null_object_literal_or_array_literal,
        );
    }

    /// tsgo validateJsonObjectLiteral (parser/parser.go:268-279).
    fn validate_json_object_literal(&mut self, node: NodeId) {
        let properties = match &self.arena.node(node).data() {
            NodeData::ObjectLiteralExpression(data) => data.properties,
            _ => None,
        };
        let Some(properties) = properties else {
            return;
        };
        let elements = self.arena.node_array(properties).nodes.to_vec();
        for element in elements {
            let NodeData::PropertyAssignment(data) = &self.arena.node(element).data() else {
                self.json_error_at_node(element, &gen::Property_assignment_expected);
                continue;
            };
            let (name, initializer) = (data.name, data.initializer);
            if let Some(name) = name {
                if !self.is_double_quoted_json_string(name) {
                    self.json_error_at_node(name, &gen::String_literal_with_double_quotes_expected);
                }
            }
            if let Some(initializer) = initializer {
                self.validate_json_value(initializer);
            }
        }
    }

    /// tsgo isDoubleQuotedString: a string literal not opened by `'`.
    fn is_double_quoted_json_string(&self, node: NodeId) -> bool {
        let node = self.arena.node(node);
        node.kind == SyntaxKind::StringLiteral && {
            let text = self.scanner.text();
            let start = crate::scanner::skip_trivia(text, node.pos as usize);
            text.as_bytes().get(start) != Some(&b'\'')
        }
    }

    /// tsgo getErrorSpanForNode (parser/parser.go:225-231): the node's
    /// range, past leading trivia unless the node is missing.
    fn json_error_at_node(&mut self, node: NodeId, message: &'static DiagnosticMessage) {
        let (pos, end) = {
            let node = self.arena.node(node);
            (node.pos as usize, node.end as usize)
        };
        let start = if pos == end {
            pos
        } else {
            crate::scanner::skip_trivia(self.scanner.text(), pos)
        };
        // tsgo appends these to the parser's diagnostics directly: a value
        // the parser already reported missing is reported again.
        self.record_parse_diagnostic(
            start,
            end.saturating_sub(start),
            message,
            Vec::new(),
            ParseDiagnosticOrigin::Parser,
            false,
        );
    }
}

fn token_to_string(kind: SyntaxKind) -> String {
    crate::tokens::token_to_string(kind).map_or_else(|| format!("{kind:?}"), str::to_owned)
}

fn token_is_identifier_or_keyword(kind: SyntaxKind) -> bool {
    kind.value() >= SyntaxKind::Identifier.value()
}

fn is_keyword(kind: SyntaxKind) -> bool {
    kind.value() >= SyntaxKind::FirstKeyword.value()
        && kind.value() <= SyntaxKind::LastKeyword.value()
}

fn is_assignment_operator(kind: SyntaxKind) -> bool {
    kind.value() >= SyntaxKind::FirstAssignment.value()
        && kind.value() <= SyntaxKind::LastAssignment.value()
}

/// tsc isLeftHandSideExpressionKind: the only left sides an assignment
/// operator may bind to; otherwise `=` is left for the outer context.
fn is_left_hand_side_expression_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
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

/// tsc OperatorPrecedence.Lowest (Comma). `getBinaryOperatorPrecedence`
/// never returns it, so the Pratt loop always consumes the first operator.
const LOWEST_OPERATOR_PRECEDENCE: i32 = 0;

/// tsc getBinaryOperatorPrecedence; -1 for non-operators (loop exits).
/// In TS 6.0 Coalesce == LogicalOR == 5.
/// OperatorPrecedenceHighest: above the precedence of every binary operator.
const OPERATOR_PRECEDENCE_HIGHEST: i32 = 20;

/// tsgo shouldConsumeBinaryOperator: a left-associative operator binds when
/// its precedence is above the current one; `**` is right-associative.
fn should_consume_binary_operator(
    operator: SyntaxKind,
    new_precedence: i32,
    precedence: i32,
) -> bool {
    if operator == SyntaxKind::AsteriskAsteriskToken {
        new_precedence >= precedence
    } else {
        new_precedence > precedence
    }
}

const fn get_binary_operator_precedence(kind: SyntaxKind) -> i32 {
    match kind {
        SyntaxKind::QuestionQuestionToken => 5,
        SyntaxKind::BarBarToken => 5,
        SyntaxKind::AmpersandAmpersandToken => 6,
        SyntaxKind::BarToken => 7,
        SyntaxKind::CaretToken => 8,
        SyntaxKind::AmpersandToken => 9,
        SyntaxKind::EqualsEqualsToken
        | SyntaxKind::ExclamationEqualsToken
        | SyntaxKind::EqualsEqualsEqualsToken
        | SyntaxKind::ExclamationEqualsEqualsToken => 10,
        SyntaxKind::LessThanToken
        | SyntaxKind::GreaterThanToken
        | SyntaxKind::LessThanEqualsToken
        | SyntaxKind::GreaterThanEqualsToken
        | SyntaxKind::InstanceOfKeyword
        | SyntaxKind::InKeyword
        | SyntaxKind::AsKeyword
        | SyntaxKind::SatisfiesKeyword => 11,
        SyntaxKind::LessThanLessThanToken
        | SyntaxKind::GreaterThanGreaterThanToken
        | SyntaxKind::GreaterThanGreaterThanGreaterThanToken => 12,
        SyntaxKind::PlusToken | SyntaxKind::MinusToken => 13,
        SyntaxKind::AsteriskToken | SyntaxKind::SlashToken | SyntaxKind::PercentToken => 14,
        SyntaxKind::AsteriskAsteriskToken => 15,
        _ => -1,
    }
}

/// tsc's viableKeywordSuggestions: keyword texts longer than two characters,
/// in textToKeywordObj order (ties in getSpellingSuggestion keep the first).
const VIABLE_KEYWORD_SUGGESTIONS: &[&str] = &[
    "abstract",
    "accessor",
    "any",
    "asserts",
    "assert",
    "bigint",
    "boolean",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "const",
    "debugger",
    "declare",
    "default",
    "defer",
    "delete",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "implements",
    "import",
    "infer",
    "instanceof",
    "interface",
    "intrinsic",
    "keyof",
    "let",
    "module",
    "namespace",
    "never",
    "new",
    "null",
    "number",
    "object",
    "package",
    "private",
    "protected",
    "public",
    "override",
    "out",
    "readonly",
    "require",
    "global",
    "return",
    "satisfies",
    "set",
    "static",
    "string",
    "super",
    "switch",
    "symbol",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "unique",
    "unknown",
    "using",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "async",
    "await",
];

/// tsc isClassMemberModifier.
fn is_class_member_modifier(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::PublicKeyword
            | SyntaxKind::PrivateKeyword
            | SyntaxKind::ProtectedKeyword
            | SyntaxKind::ReadonlyKeyword
            | SyntaxKind::StaticKeyword
            | SyntaxKind::OverrideKeyword
            | SyntaxKind::AccessorKeyword
    )
}

/// tsc-port: isIdentifierText @6.0.3
/// tsc-hash: ce44c13a3f2ea2f826209e812605d2e30c3ff5a4e9a6925a0683821d18048b5d
/// tsc-span: _tsc.js:8676-8687
///
/// tsgo's IsIdentifierText (scanner/utilities.go:129) reads no target.
pub fn is_identifier_text(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    crate::chars::is_identifier_start(first) && chars.all(crate::chars::is_identifier_part)
}

/// tsc getSpellingSuggestion.
fn get_spelling_suggestion<'a>(name: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let name_chars: Vec<char> = name.chars().collect();
    let maximum_length_difference = 2.max((0.34 * name_chars.len() as f64).floor() as usize);
    let mut best_distance = (name_chars.len() as f64 * 0.4).floor() + 1.0;
    let mut best_candidate = None;
    for &candidate in candidates {
        let candidate_chars: Vec<char> = candidate.chars().collect();
        if candidate_chars.len().abs_diff(name_chars.len()) > maximum_length_difference {
            continue;
        }
        if candidate == name {
            continue;
        }
        if candidate_chars.len() < 3 && candidate.to_lowercase() != name.to_lowercase() {
            continue;
        }
        let Some(distance) =
            levenshtein_with_max(&name_chars, &candidate_chars, best_distance - 0.1)
        else {
            continue;
        };
        debug_assert!(distance < best_distance);
        best_distance = distance;
        best_candidate = Some(candidate);
    }
    best_candidate
}

/// tsc levenshteinWithMax (char-swap cost 0.1, substitution 2, in/del 1).
fn levenshtein_with_max(s1: &[char], s2: &[char], max: f64) -> Option<f64> {
    let mut previous: Vec<f64> = (0..=s2.len()).map(|i| i as f64).collect();
    let mut current: Vec<f64> = vec![0.0; s2.len() + 1];
    let big = max + 0.01;
    for i in 1..=s1.len() {
        let c1 = s1[i - 1];
        let min_j = ((i as f64 - max).max(1.0)).ceil() as usize;
        let max_j = ((max + i as f64).min(s2.len() as f64)).floor() as usize;
        current[0] = i as f64;
        let mut col_min = i as f64;
        for entry in current.iter_mut().take(min_j).skip(1) {
            *entry = big;
        }
        for j in min_j..=max_j {
            let substitution_distance = if s1[i - 1].to_lowercase().eq(s2[j - 1].to_lowercase()) {
                previous[j - 1] + 0.1
            } else {
                previous[j - 1] + 2.0
            };
            let dist = if c1 == s2[j - 1] {
                previous[j - 1]
            } else {
                (previous[j] + 1.0)
                    .min(current[j - 1] + 1.0)
                    .min(substitution_distance)
            };
            current[j] = dist;
            col_min = col_min.min(dist);
        }
        for entry in current.iter_mut().take(s2.len() + 1).skip(max_j + 1) {
            *entry = big;
        }
        if col_min > max {
            return None;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    let res = previous[s2.len()];
    if res > max {
        None
    } else {
        Some(res)
    }
}

/// tsc getSpaceSuggestion.
fn get_space_suggestion(expression_text: &str) -> Option<String> {
    for &keyword in VIABLE_KEYWORD_SUGGESTIONS {
        if expression_text.len() > keyword.len() + 2 && expression_text.starts_with(keyword) {
            return Some(format!("{} {}", keyword, &expression_text[keyword.len()..]));
        }
    }
    None
}

fn context_flags_for_function_body(is_generator: bool, is_async: bool) -> (NodeFlags, NodeFlags) {
    let mut set = NodeFlags::NONE;
    let mut clear = NodeFlags::NONE;
    if is_generator {
        set |= NodeFlags::YIELD_CONTEXT;
    } else {
        clear |= NodeFlags::YIELD_CONTEXT;
    }
    if is_async {
        set |= NodeFlags::AWAIT_CONTEXT;
    } else {
        clear |= NodeFlags::AWAIT_CONTEXT;
    }
    (set, clear)
}

/// Directive-only planning for bundled declaration libraries. A source with
/// any potentially load-bearing syntax declines this path. Its full parse
/// is performed by the loader's placement stripe or by ordinary adoption.
pub(crate) fn direct_library_metadata(text: &str) -> Option<(bool, Vec<crate::FileReference>)> {
    use crate::SyntaxKind as K;
    let raw = leading_reference_directives(text);
    if !raw.errors.is_empty()
        || !raw.paths.is_empty()
        || !raw.types.is_empty()
        || !raw.amd_dependencies.is_empty()
        || raw.module_name.is_some()
        || raw.has_jsx_import_source_pragma
        || raw.has_jsx_runtime_pragma
        || text.contains("\\u")
    {
        return None;
    }
    // Hosted import syntax is inside comments, outside the ordinary token
    // stream. Decline every spelling except empty import() and import.meta
    // prose, and @import prose whose immediate module-specifier expression
    // cannot be a string literal. In particular lib.dom mentions CSS's
    // "@import at-rule", "@import rule." and "@import, ..."; those must not
    // disable direct placement of the entire DOM library. Escaped keywords
    // were conservatively excluded above.
    for (index, _) in text.match_indices("import") {
        let before = text[..index].chars().next_back();
        let after = text[index + 6..].chars().next();
        let identifier_part = |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '$');
        if before.is_some_and(identifier_part) || after.is_some_and(identifier_part) {
            continue;
        }
        let rest = text[index + 6..].trim_start();
        if before == Some('@') {
            let mut tokens =
                crate::scan_byte_tokens(rest, crate::scanner::LanguageVariant::Standard);
            let first = tokens.next().map(|t| t.kind).unwrap_or(K::EndOfFileToken);
            let second = tokens.next().map(|t| t.kind).unwrap_or(K::EndOfFileToken);
            let prose = first == K::CommaToken
                || first == K::Identifier
                    && matches!(second, K::MinusToken | K::DotToken | K::EndOfFileToken);
            if !prose {
                return None;
            }
        } else if !rest.starts_with(".meta")
            && !rest
                .strip_prefix('(')
                .is_some_and(|r| r.trim_start().starts_with(')'))
        {
            return None;
        }
    }
    let mut external = false;
    let mut brace_depth = 0usize;
    let mut template_braces = Vec::new();
    let mut scanner = Scanner::new(text, crate::scanner::LanguageVariant::Standard);
    loop {
        let kind = scanner.scan();
        if kind == K::EndOfFileToken {
            break;
        }
        // A raw token iterator cannot resume after a template interpolation:
        // the closing backtick would swallow subsequent declarations as text.
        // Rescan exactly at each matching interpolation close, including nested
        // templates, so an import after a template can never be hidden.
        if kind == K::CloseBraceToken && template_braces.last() == Some(&brace_depth) {
            match scanner.re_scan_template_token(false) {
                K::TemplateTail => {
                    template_braces.pop();
                }
                K::TemplateMiddle => {}
                _ => return None,
            }
            continue;
        }
        match kind {
            K::ImportKeyword | K::SlashToken | K::SlashEqualsToken => return None,
            K::TemplateHead => template_braces.push(brace_depth),
            K::OpenBraceToken => brace_depth += 1,
            K::CloseBraceToken => brace_depth = brace_depth.checked_sub(1)?,
            K::ModuleKeyword => {
                let saved = scanner.save();
                if scanner.scan() == K::StringLiteral {
                    return None;
                }
                scanner.restore(saved);
            }
            K::ExportKeyword => {
                if brace_depth != 0 || !template_braces.is_empty() {
                    return None;
                }
                if scanner.scan() != K::OpenBraceToken || scanner.scan() != K::CloseBraceToken {
                    return None;
                }
                let saved = scanner.save();
                if scanner.scan() == K::FromKeyword {
                    return None;
                }
                scanner.restore(saved);
                external = true;
            }
            _ => {}
        }
    }
    if brace_depth != 0 || !template_braces.is_empty() {
        return None;
    }
    Some((
        external,
        raw.libs
            .into_iter()
            .map(|r| crate::FileReference {
                file_name: r.file_name.into(),
                pos: text[..r.start].encode_utf16().count() as u32,
                end: text[..r.end].encode_utf16().count() as u32,
                preserve: r.preserve,
            })
            .collect(),
    ))
}

pub(crate) fn leading_library_references(text: &str) -> Vec<crate::FileReference> {
    leading_reference_directives(text)
        .libs
        .into_iter()
        .map(|reference| crate::FileReference {
            file_name: reference.file_name.into(),
            pos: text[..reference.start].encode_utf16().count() as u32,
            end: text[..reference.end].encode_utf16().count() as u32,
            preserve: reference.preserve,
        })
        .collect()
}

#[cfg(test)]
#[path = "../tests/unit/parser/recovery.rs"]
mod recovery_tests;

#[cfg(test)]
#[path = "../tests/unit/parser/tests.rs"]
mod tests;
