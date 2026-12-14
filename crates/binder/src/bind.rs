//! The bind walk: bind / bindEach / bindEachChild /
//! bindEachFunctionsFirst, the bindChildren dispatch, and stage 3.4's
//! bindWorker with its per-kind symbol arms, the strict-mode check
//! family, and the contextual-identifier checks. The flow-aware
//! bindChildren arms are stage 3.5; the JS special-assignment symbol
//! bodies landed in phase 9.8a, with their remaining checker consumers
//! owned by 9.8b/9.8c.

use crate::assignment::{
    access_expression_of, get_assignment_declaration_kind, get_element_or_property_access_name,
    AssignmentDeclarationKind,
};
use crate::containers::{get_container_flags, get_container_flags_for_kind, ContainerFlags};
#[cfg(test)]
use crate::declare::Binder;
use crate::declare::{BinderWorker, TableRef};
use crate::flow::FlowId;
use crate::node_util::{
    can_have_flow_node, declaration_name_to_string, get_containing_class, get_error_span_for_node,
    get_jsdoc_host, has_dynamic_name, id_text, is_assignment_operator, is_async_function,
    is_auto_accessor_property_declaration, is_binding_pattern, is_block_or_catch_scoped,
    is_destructuring_assignment, is_entity_name_expression, is_function_like_kind,
    is_identifier_name, is_in_top_level_context, is_jsdoc_type_alias, is_narrowable_operand,
    is_narrowable_reference, is_narrowing_expression, is_object_literal_method,
    is_object_literal_or_class_expression_method_or_accessor, is_parameter_property_declaration,
    is_part_of_parameter_declaration, is_part_of_type_query, is_potentially_executable_node,
    jsdoc_full_name, jsdoc_statement_host, jsdoc_type_expression, kind_of, name_field_of,
    parent_of, statements_of,
};
use crate::symbols::{InternalSymbolName, SymbolId};
use tsc_diagnostics::{gen as diagnostics, DiagnosticArgument, DiagnosticMessage};
use tsc_syntax::{for_each_child_mut, NodeArrayId, NodeData, NodeId, SyntaxKind};
use tsc_types::{EscapedName, FlowFlags, JsStr, JsString, ModifierFlags, NodeFlags, SymbolFlags};

#[path = "bind_kind_dispatch.rs"]
mod kind_dispatch;

impl<'a> BinderWorker<'a> {
    /// tsc-port: bindSourceFile2 @6.0.3
    /// tsc-hash: 213891d27022fad429657a32a61e019a181b1fa5a1abd1f54586b72fdc3495a1
    /// tsc-span: _tsc.js:42456-42505
    ///
    /// The closure-state reset tail is unnecessary (a Binder is
    /// per-file). file.symbolCount == symbols.len().
    pub fn bind_source_file(&mut self) {
        self.bind(Some(self.source.root));
        // tsgo bindContainer's source-file tail (TypeScript 7.1): the JSDoc
        // type aliases first, then the CommonJS variables and the type
        // exports promoted onto `export=`; expandos bind after the file.
        self.delayed_bind_jsdoc_typedef_tags();
        self.bind_common_js_file_tail();
        self.bind_deferred_expando_assignments();
        self.bind_jsdoc_imports();
        // The graph is complete: its label lists go into one exact pool.
        self.flow.freeze();
    }

    /// tsc-port: bind @6.0.3
    /// tsc-hash: d0f56450cb1e141f74a40208f49a2952dd81d23e726f1c07e9d897b22a56f546
    /// tsc-span: _tsc.js:44226-44255
    ///
    /// setParent is unnecessary (arena parents are finalized at parse
    /// time).
    #[inline]
    pub fn bind(&mut self, node: Option<NodeId>) {
        #[cfg(test)]
        if tests::reference_bind_enabled() {
            self.bind_reference_spine(node);
            return;
        }
        if let Some(node) = node {
            self.bind_node(node);
        }
    }

    #[inline(never)]
    fn bind_node(&mut self, node: NodeId) {
        let kind = kind_of(self.source, node);
        // About a third of the nodes are identifiers. In TS they have no
        // child, container or JSDoc work. Go directly to their binding.
        if kind == SyntaxKind::Identifier && !self.is_in_js_file() {
            self.bind_identifier(node);
            return;
        }
        self.bind_kind_dispatch(node, kind);
    }

    #[inline(never)]
    fn bind_known_kind<const KIND: u16>(&mut self, node: NodeId) {
        let kind = const { SyntaxKind::from_u16(KIND).expect("a generated syntax kind") };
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
                self.bind_container_for_kind(node, container_flags, kind);
            }
        } else {
            self.bind_jsdoc(node);
        }
    }

    #[inline(never)]
    fn bind_noop_token_in_js(&mut self, node: NodeId) {
        self.bind_reparsed_jsdoc_namespaces(node);
        self.bind_jsdoc(node);
    }

    /// tsc-port: bindWorker @6.0.3
    /// tsc-hash: 4b259323fa2534e8d67ea9485669ddbff8e0a5a252719533558d6d8e99181588
    /// tsc-span: _tsc.js:44287-44527
    #[inline(always)]
    pub(crate) fn bind_worker(&mut self, node: NodeId, kind: SyntaxKind) {
        match kind {
            SyntaxKind::Identifier => self.bind_identifier(node),
            SyntaxKind::ThisKeyword => {
                self.seen_this_keyword = true;
                if let Some(current_flow) = self.current_flow {
                    self.node_flow.insert(node, current_flow);
                }
                self.check_contextual_identifier(node);
            }
            SyntaxKind::QualifiedName => {
                if let Some(current_flow) = self.current_flow {
                    if is_part_of_type_query(self.source, node) {
                        self.node_flow.insert(node, current_flow);
                    }
                }
            }
            SyntaxKind::MetaProperty | SyntaxKind::SuperKeyword => {
                if let Some(current_flow) = self.current_flow {
                    self.node_flow.insert(node, current_flow);
                }
            }
            SyntaxKind::PrivateIdentifier => self.check_private_identifier(node),
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
                if let Some(current_flow) = self.current_flow {
                    if is_narrowable_reference(self.source, node) {
                        self.node_flow.insert(node, current_flow);
                    }
                }
                // tsgo bindWorker (TypeScript 7.1) binds no special property
                // declarations (JSDoc-typed `this.p;` statements); CommonJS
                // `module` / `exports` are declared at the end of the file.
            }
            SyntaxKind::BinaryExpression => {
                match self.get_assignment_declaration_kind(node) {
                    AssignmentDeclarationKind::ExportsProperty => {
                        self.bind_exports_or_object_define_property(node)
                    }
                    AssignmentDeclarationKind::ModuleExports => {
                        self.bind_module_exports_assignment(node)
                    }
                    AssignmentDeclarationKind::ThisProperty => {
                        self.bind_this_property_assignment(node)
                    }
                    AssignmentDeclarationKind::Property => {
                        self.bind_expando_property_assignment(node)
                    }
                    AssignmentDeclarationKind::None => {}
                    _ => debug_assert!(
                        false,
                        "Unknown binary expression special property assignment kind"
                    ),
                }
                self.check_strict_mode_binary_expression(node);
            }
            SyntaxKind::CatchClause => self.check_strict_mode_catch_clause(node),
            SyntaxKind::DeleteExpression => self.check_strict_mode_delete_expression(node),
            SyntaxKind::PostfixUnaryExpression => {
                self.check_strict_mode_postfix_unary_expression(node)
            }
            SyntaxKind::PrefixUnaryExpression => {
                self.check_strict_mode_prefix_unary_expression(node)
            }
            SyntaxKind::WithStatement => self.check_strict_mode_with_statement(node),
            SyntaxKind::LabeledStatement => self.check_strict_mode_labeled_statement(node),
            SyntaxKind::ThisType => {
                self.seen_this_keyword = true;
            }
            SyntaxKind::TypePredicate => {}
            SyntaxKind::TypeParameter => self.bind_type_parameter(node),
            SyntaxKind::Parameter => self.bind_parameter(node),
            SyntaxKind::VariableDeclaration => {
                self.bind_variable_declaration_or_binding_element(node)
            }
            SyntaxKind::BindingElement => {
                if let Some(current_flow) = self.current_flow {
                    self.node_flow.insert(node, current_flow);
                }
                self.bind_variable_declaration_or_binding_element(node);
            }
            SyntaxKind::PropertyDeclaration | SyntaxKind::PropertySignature => {
                self.bind_property_worker(node)
            }
            SyntaxKind::PropertyAssignment | SyntaxKind::ShorthandPropertyAssignment => {
                self.bind_property_or_method_or_accessor(
                    node,
                    SymbolFlags::PROPERTY,
                    SymbolFlags::PROPERTY_EXCLUDES,
                );
            }
            SyntaxKind::EnumMember => {
                self.bind_property_or_method_or_accessor(
                    node,
                    SymbolFlags::ENUM_MEMBER,
                    SymbolFlags::ENUM_MEMBER_EXCLUDES,
                );
            }
            SyntaxKind::CallSignature
            | SyntaxKind::ConstructSignature
            | SyntaxKind::IndexSignature => {
                self.declare_symbol_and_add_to_symbol_table(
                    node,
                    SymbolFlags::SIGNATURE,
                    SymbolFlags::NONE,
                );
            }
            SyntaxKind::MethodDeclaration | SyntaxKind::MethodSignature => {
                let optional = if self.question_token_of(node).is_some() {
                    SymbolFlags::OPTIONAL
                } else {
                    SymbolFlags::NONE
                };
                // tsgo binder.go:664-665: an object literal's method
                // conflicts with every other value of its name (tsc's
                // PropertyExcludes let it merge into an accessor).
                let excludes = if is_object_literal_method(self.source, node) {
                    SymbolFlags::VALUE
                } else {
                    SymbolFlags::METHOD_EXCLUDES
                };
                self.bind_property_or_method_or_accessor(
                    node,
                    SymbolFlags::METHOD | optional,
                    excludes,
                );
                self.declare_reparsed_overloads(node);
            }
            SyntaxKind::FunctionDeclaration => self.bind_function_declaration(node),
            SyntaxKind::Constructor => {
                self.declare_symbol_and_add_to_symbol_table(
                    node,
                    SymbolFlags::CONSTRUCTOR,
                    SymbolFlags::NONE,
                );
                self.declare_reparsed_overloads(node);
            }
            SyntaxKind::GetAccessor => {
                self.bind_property_or_method_or_accessor(
                    node,
                    SymbolFlags::GET_ACCESSOR,
                    SymbolFlags::GET_ACCESSOR_EXCLUDES,
                );
            }
            SyntaxKind::SetAccessor => {
                self.bind_property_or_method_or_accessor(
                    node,
                    SymbolFlags::SET_ACCESSOR,
                    SymbolFlags::SET_ACCESSOR_EXCLUDES,
                );
            }
            SyntaxKind::FunctionType
            | SyntaxKind::JSDocFunctionType
            | SyntaxKind::JSDocSignature
            | SyntaxKind::ConstructorType => self.bind_function_or_constructor_type(node),
            SyntaxKind::TypeLiteral | SyntaxKind::JSDocTypeLiteral | SyntaxKind::MappedType => {
                self.bind_anonymous_declaration(
                    node,
                    SymbolFlags::TYPE_LITERAL,
                    EscapedName::internal(InternalSymbolName::TYPE),
                );
            }
            SyntaxKind::ObjectLiteralExpression => {
                // tsc bindObjectLiteralExpression (43955).
                self.bind_anonymous_declaration(
                    node,
                    SymbolFlags::OBJECT_LITERAL,
                    EscapedName::internal(InternalSymbolName::OBJECT),
                );
            }
            SyntaxKind::FunctionExpression | SyntaxKind::ArrowFunction => {
                self.bind_function_expression(node)
            }
            SyntaxKind::CallExpression => match self.get_assignment_declaration_kind(node) {
                AssignmentDeclarationKind::ObjectDefinePropertyValue => {
                    self.bind_expando_property_assignment(node)
                }
                AssignmentDeclarationKind::ObjectDefinePropertyExports => {
                    self.bind_exports_or_object_define_property(node)
                }
                // bindWorker: `if (isInJSFile(node)) bindCallExpression(node)`
                // — only a JavaScript file's `require()` call makes it a
                // CommonJS module; a TypeScript script keeps its global scope
                // (and its declaration emit).
                AssignmentDeclarationKind::None => {
                    if self.is_in_js_file() {
                        self.bind_call_expression(node)
                    }
                }
                _ => debug_assert!(false, "Unknown call expression assignment declaration kind"),
            },
            SyntaxKind::ClassExpression | SyntaxKind::ClassDeclaration => {
                self.bind_class_like_declaration(node);
            }
            SyntaxKind::InterfaceDeclaration => {
                self.bind_block_scoped_declaration(
                    node,
                    SymbolFlags::INTERFACE,
                    SymbolFlags::INTERFACE_EXCLUDES,
                );
            }
            SyntaxKind::TypeAliasDeclaration => {
                self.bind_block_scoped_declaration(
                    node,
                    SymbolFlags::TYPE_ALIAS,
                    SymbolFlags::TYPE_ALIAS_EXCLUDES,
                );
            }
            SyntaxKind::EnumDeclaration => self.bind_enum_declaration(node),
            SyntaxKind::ModuleDeclaration => self.bind_module_declaration(node),
            SyntaxKind::JsxAttributes => {
                // tsc bindJsxAttributes (43958).
                self.bind_anonymous_declaration(
                    node,
                    SymbolFlags::OBJECT_LITERAL,
                    EscapedName::internal(InternalSymbolName::JSX_ATTRIBUTES),
                );
            }
            SyntaxKind::JsxAttribute => {
                self.declare_symbol_and_add_to_symbol_table(
                    node,
                    SymbolFlags::PROPERTY,
                    SymbolFlags::PROPERTY_EXCLUDES,
                );
            }
            SyntaxKind::JSDocParameterTag => {
                match parent_of(self.source, node).map(|parent| kind_of(self.source, parent)) {
                    Some(SyntaxKind::JSDocSignature) => self.bind_parameter(node),
                    Some(SyntaxKind::JSDocTypeLiteral) => self.bind_jsdoc_property_like_tag(node),
                    _ => {}
                }
            }
            SyntaxKind::JSDocPropertyTag => self.bind_jsdoc_property_like_tag(node),
            SyntaxKind::JSDocTypedefTag | SyntaxKind::JSDocCallbackTag => {
                if !self.is_reparsed_jsdoc_namespace(node) {
                    self.delayed_type_aliases.push(node)
                }
            }
            SyntaxKind::JSDocOverloadTag => self.bind(jsdoc_type_expression(self.source, node)),
            SyntaxKind::JSDocImportTag => self.js_doc_imports.push(node),
            SyntaxKind::ImportEqualsDeclaration
            | SyntaxKind::NamespaceImport
            | SyntaxKind::ImportSpecifier
            | SyntaxKind::ExportSpecifier => {
                self.declare_symbol_and_add_to_symbol_table(
                    node,
                    SymbolFlags::ALIAS,
                    SymbolFlags::ALIAS_EXCLUDES,
                );
            }
            SyntaxKind::NamespaceExportDeclaration => self.bind_namespace_export_declaration(node),
            SyntaxKind::ImportClause => self.bind_import_clause(node),
            SyntaxKind::ExportDeclaration => self.bind_export_declaration(node),
            SyntaxKind::ExportAssignment => self.bind_export_assignment(node),
            SyntaxKind::SourceFile => self.bind_source_file_if_external_module(),
            _ => {}
        }
    }

    #[inline(never)]
    fn bind_identifier(&mut self, node: NodeId) {
        if self.identifier_is_in_jsdoc_namespace(node) {
            self.bind_identifier_namespace(node);
            return;
        }
        let name = self
            .source
            .arena
            .node(node)
            .as_identifier()
            .expect("an Identifier binding has an Identifier payload")
            .escaped_text;
        if !name.may_be_contextual_identifier() {
            if let Some(current_flow) = self.current_flow {
                self.node_flow.insert(node, current_flow);
            }
            return;
        }
        if let Some(current_flow) = self.current_flow {
            self.node_flow.insert(node, current_flow);
        }
        self.check_contextual_identifier(node);
    }

    #[inline(never)]
    fn bind_identifier_namespace(&mut self, node: NodeId) {
        let mut declaration = parent_of(self.source, node);
        while declaration.is_some_and(|candidate| !is_jsdoc_type_alias(self.source, candidate)) {
            declaration = declaration.and_then(|candidate| parent_of(self.source, candidate));
        }
        if let Some(declaration) = declaration {
            self.bind_block_scoped_declaration(
                declaration,
                SymbolFlags::TYPE_ALIAS,
                SymbolFlags::TYPE_ALIAS_EXCLUDES,
            );
        }
    }

    fn question_token_of(&self, node: NodeId) -> Option<NodeId> {
        let binding_node = self.source.arena.node(node);
        match binding_node.kind {
            SyntaxKind::MethodDeclaration => {
                let data = binding_node
                    .as_method_declaration()
                    .expect("selected payload kind");
                data.question_token
            }
            SyntaxKind::MethodSignature => {
                let data = binding_node
                    .as_method_signature()
                    .expect("selected payload kind");
                data.question_token
            }
            SyntaxKind::PropertyDeclaration => {
                let data = binding_node
                    .as_property_declaration()
                    .expect("selected payload kind");
                data.question_token
            }
            SyntaxKind::PropertySignature => {
                let data = binding_node
                    .as_property_signature()
                    .expect("selected payload kind");
                data.question_token
            }
            SyntaxKind::ShorthandPropertyAssignment => {
                let data = binding_node
                    .as_shorthand_property_assignment()
                    .expect("selected payload kind");
                data.question_token
            }
            SyntaxKind::Parameter => {
                let data = binding_node.as_parameter().expect("selected payload kind");
                data.question_token
            }
            _ => None,
        }
    }

    /// tsc-port: bindPropertyWorker @6.0.3
    /// tsc-hash: 2d80021a99e0e4fb8ce5310be7f20a839a3b2a1e609836ca1f88b8beace1bfb4
    /// tsc-span: _tsc.js:44528-44533
    fn bind_property_worker(&mut self, node: NodeId) {
        let is_auto_accessor = is_auto_accessor_property_declaration(self.source, node);
        let includes = if is_auto_accessor {
            SymbolFlags::ACCESSOR
        } else {
            SymbolFlags::PROPERTY
        };
        let excludes = if is_auto_accessor {
            SymbolFlags::ACCESSOR_EXCLUDES
        } else {
            SymbolFlags::PROPERTY_EXCLUDES
        };
        let optional = if self.question_token_of(node).is_some() {
            SymbolFlags::OPTIONAL
        } else {
            SymbolFlags::NONE
        };
        self.bind_property_or_method_or_accessor(node, includes | optional, excludes);
    }

    /// tsc-port: bindSourceFileIfExternalModule @6.0.3
    /// tsc-hash: ee6372c3aeed05fe2b1e873a97a17d6edd99db19d3a1ac8f39dc931e39e169d6
    /// tsc-span: _tsc.js:44537-44547
    fn bind_source_file_if_external_module(&mut self) {
        self.set_export_context_flag(self.source.root);
        if self.source.external_module_indicator.is_some() {
            self.bind_source_file_as_external_module();
        } else if self.source.file_name.ends_with(".json") {
            self.bind_source_file_as_external_module();
            let file_symbol = self.node_symbol[&self.source.root];
            self.declare_symbol(
                TableRef::Exports(file_symbol),
                Some(file_symbol),
                self.source.root,
                SymbolFlags::PROPERTY,
                SymbolFlags::ALL,
                false,
                false,
            );
            // tsc restores file.symbol to the module symbol.
            self.node_symbol.insert(self.source.root, file_symbol);
        }
    }

    /// tsc-port: bindSourceFileAsExternalModule @6.0.3
    /// tsc-hash: 7bda49b81e8882c21b8464f79529c189f0ddcab650d13ef4a160addba9cd9a07
    /// tsc-span: _tsc.js:44548-44550
    fn bind_source_file_as_external_module(&mut self) {
        let name = EscapedName::quoted_module(remove_file_extension(self.source.file_name.as_js()));
        self.bind_anonymous_declaration(self.source.root, SymbolFlags::VALUE_MODULE, name);
    }

    /// tsc-port: bindExportAssignment @6.0.3
    /// tsc-hash: e26617be015ef87d9cb71bd6834e840e06e88195bad8694f4845d9891ccae92a
    /// tsc-span: _tsc.js:44551-44561
    fn bind_export_assignment(&mut self, node: NodeId) {
        match self.container_symbol() {
            None => {
                let name = self.get_declaration_name(node);
                self.bind_anonymous_declaration(
                    node,
                    SymbolFlags::VALUE,
                    name.unwrap_or_else(|| EscapedName::internal(InternalSymbolName::MISSING)),
                );
            }
            Some(container_symbol) => {
                let flags = if self.export_assignment_is_alias(node) {
                    SymbolFlags::ALIAS
                } else {
                    SymbolFlags::PROPERTY
                };
                let symbol = self.declare_symbol(
                    TableRef::Exports(container_symbol),
                    Some(container_symbol),
                    node,
                    flags,
                    SymbolFlags::ALL,
                    false,
                    false,
                );
                let is_export_equals = matches!(
                    &self.source.arena.node(node).data(),
                    NodeData::ExportAssignment(data) if data.is_export_equals == Some(true)
                );
                if is_export_equals {
                    self.set_value_declaration(symbol, node);
                }
            }
        }
    }

    /// tsc exportAssignmentIsAlias (15732): entity-name or class
    /// expressions alias.
    fn export_assignment_is_alias(&self, node: NodeId) -> bool {
        let expression = match &self.source.arena.node(node).data() {
            NodeData::ExportAssignment(data) => data.expression,
            _ => None,
        };
        let Some(expression) = expression else {
            return false;
        };
        is_entity_name_expression(self.source, expression)
            || kind_of(self.source, expression) == SyntaxKind::ClassExpression
    }

    /// tsc-port: bindNamespaceExportDeclaration @6.0.3
    /// tsc-hash: c70e7257e5f174200353fbfb309b298bacae4f8e5794ebe71465045c20398876
    /// tsc-span: _tsc.js:44562-44573
    fn bind_namespace_export_declaration(&mut self, node: NodeId) {
        let modifiers = crate::node_util::modifiers_of(self.source, node);
        let has_modifiers = modifiers
            .map(|modifiers| !self.source.arena.node_array(modifiers).nodes.is_empty())
            .unwrap_or(false);
        if has_modifiers {
            let diag =
                self.diagnostic_for_node(node, &diagnostics::Modifiers_cannot_appear_here, &[]);
            self.bind_diagnostics.push(diag);
        }
        let parent = parent_of(self.source, node);
        let message: Option<&'static DiagnosticMessage> =
            if parent.is_none_or(|parent| kind_of(self.source, parent) != SyntaxKind::SourceFile) {
                Some(&diagnostics::Global_module_exports_may_only_appear_at_top_level)
            } else if self.source.external_module_indicator.is_none() {
                Some(&diagnostics::Global_module_exports_may_only_appear_in_module_files)
            } else if !self.source.is_declaration_file {
                Some(&diagnostics::Global_module_exports_may_only_appear_in_declaration_files)
            } else {
                None
            };
        match message {
            Some(message) => {
                let diag = self.diagnostic_for_node(node, message, &[]);
                self.bind_diagnostics.push(diag);
            }
            None => {
                let file_symbol = self.node_symbol[&self.source.root];
                self.declare_symbol(
                    TableRef::GlobalExports(file_symbol),
                    Some(file_symbol),
                    node,
                    SymbolFlags::ALIAS,
                    SymbolFlags::ALIAS_EXCLUDES,
                    false,
                    false,
                );
            }
        }
    }

    /// tsc-port: bindExportDeclaration @6.0.3
    /// tsc-hash: d6d358b0a0eb6ef482febcef992fb422846a31fb14ac856ff0239d0594b01f48
    /// tsc-span: _tsc.js:44574-44583
    fn bind_export_declaration(&mut self, node: NodeId) {
        let export_clause = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::ExportDeclaration => {
                    let data = binding_node
                        .as_export_declaration()
                        .expect("selected payload kind");
                    data.export_clause
                }
                _ => None,
            }
        };
        match self.container_symbol() {
            None => {
                let name = self.get_declaration_name(node);
                self.bind_anonymous_declaration(
                    node,
                    SymbolFlags::EXPORT_STAR,
                    name.unwrap_or_else(|| EscapedName::internal(InternalSymbolName::MISSING)),
                );
            }
            Some(container_symbol) => match export_clause {
                None => {
                    self.declare_symbol(
                        TableRef::Exports(container_symbol),
                        Some(container_symbol),
                        node,
                        SymbolFlags::EXPORT_STAR,
                        SymbolFlags::NONE,
                        false,
                        false,
                    );
                }
                Some(clause) if kind_of(self.source, clause) == SyntaxKind::NamespaceExport => {
                    self.declare_symbol(
                        TableRef::Exports(container_symbol),
                        Some(container_symbol),
                        clause,
                        SymbolFlags::ALIAS,
                        SymbolFlags::ALIAS_EXCLUDES,
                        false,
                        false,
                    );
                }
                Some(_) => {}
            },
        }
    }

    /// tsc-port: bindImportClause @6.0.3
    /// tsc-hash: 4eb6019b7c5a8c5861cdfb01745666a30d7659df8a6b347afecd690fd8685421
    /// tsc-span: _tsc.js:44584-44588
    fn bind_import_clause(&mut self, node: NodeId) {
        let has_name = matches!(
            &self.source.arena.node(node).data(),
            NodeData::ImportClause(data) if data.name.is_some()
        );
        if has_name {
            self.declare_symbol_and_add_to_symbol_table(
                node,
                SymbolFlags::ALIAS,
                SymbolFlags::ALIAS_EXCLUDES,
            );
        }
    }

    /// tsc-port: bindFunctionOrConstructorType @6.0.3
    /// tsc-hash: 2b032427f0347c636459d255cb077467972f72bde41f0185e717f1d852d58f32
    /// tsc-span: _tsc.js:43947-43954
    ///
    /// A `__call`/`__new` member inside a fresh `__type` symbol.
    fn bind_function_or_constructor_type(&mut self, node: NodeId) {
        let name = self
            .get_declaration_name(node)
            .unwrap_or_else(|| EscapedName::internal(InternalSymbolName::MISSING));
        let symbol = self.symbols.alloc(SymbolFlags::SIGNATURE, name);
        self.add_declaration_to_symbol(symbol, node, SymbolFlags::SIGNATURE);
        let type_literal_symbol = self.symbols.alloc(
            SymbolFlags::TYPE_LITERAL,
            EscapedName::internal(InternalSymbolName::TYPE),
        );
        self.add_declaration_to_symbol(type_literal_symbol, node, SymbolFlags::TYPE_LITERAL);
        std::sync::Arc::make_mut(self.symbols.symbol_mut(type_literal_symbol).members_mut())
            .insert(name, symbol);
    }

    /// tsc-port: bindAnonymousDeclaration @6.0.3
    /// tsc-hash: fb38c5d17920eaa351babeb20f49997a2767716808542506ba9fc182431bd1fa
    /// tsc-span: _tsc.js:43964-43971
    pub fn bind_anonymous_declaration(
        &mut self,
        node: NodeId,
        symbol_flags: SymbolFlags,
        name: EscapedName,
    ) -> SymbolId {
        let symbol = self.symbols.alloc(symbol_flags, name);
        if symbol_flags.intersects(SymbolFlags::ENUM_MEMBER | SymbolFlags::CLASS_MEMBER) {
            self.symbols.symbol_mut(symbol).parent = self.container_symbol();
        }
        self.add_declaration_to_symbol(symbol, node, symbol_flags);
        symbol
    }

    /// tsc-port: bindBlockScopedDeclaration @6.0.3
    /// tsc-hash: 3d334e9a90d6bdfdb3b7d79213ed700060d8357423cf382de8dede406b119b7f
    /// tsc-span: _tsc.js:43972-43998
    /// tsc-port: isExternalOrCommonJsModule @6.0.3
    /// tsc-hash: e395fd4c4d5df1373eb3cc17bc653dfcd8f2e41b9e32d949b3063633dc02c07d
    /// tsc-span: _tsc.js:14119-14121
    fn bind_block_scoped_declaration(
        &mut self,
        node: NodeId,
        symbol_flags: SymbolFlags,
        symbol_excludes: SymbolFlags,
    ) {
        let block_scope_container = self
            .block_scope_container
            .expect("block-scoped declaration outside any container");
        match kind_of(self.source, block_scope_container) {
            SyntaxKind::ModuleDeclaration => {
                self.declare_module_member(node, symbol_flags, symbol_excludes);
            }
            SyntaxKind::SourceFile
                if self.container == Some(self.source.root)
                    && (self.source.external_module_indicator.is_some()
                        || self.common_js_module_indicator.is_some()) =>
            {
                self.declare_module_member(node, symbol_flags, symbol_excludes);
            }
            _ => {
                self.ensure_locals(block_scope_container);
                self.declare_symbol(
                    TableRef::Locals(block_scope_container),
                    None,
                    node,
                    symbol_flags,
                    symbol_excludes,
                    false,
                    false,
                );
            }
        }
    }

    /// tsc-port: bindClassLikeDeclaration @6.0.3
    /// tsc-hash: 99c4658cce8205caca5415451c09de5eb349fec84f1153114f4f0e2dd5126473
    /// tsc-span: _tsc.js:44979-45000
    fn bind_class_like_declaration(&mut self, node: NodeId) {
        if kind_of(self.source, node) == SyntaxKind::ClassDeclaration {
            self.bind_block_scoped_declaration(
                node,
                SymbolFlags::CLASS,
                SymbolFlags::CLASS_EXCLUDES,
            );
        } else {
            let name = name_field_of(self.source, node);
            let binding_name = name
                .and_then(|name| match &self.source.arena.node(name).data() {
                    NodeData::Identifier(data) => Some(data.escaped_text),
                    _ => None,
                })
                .unwrap_or_else(|| EscapedName::internal(InternalSymbolName::CLASS));
            self.bind_anonymous_declaration(node, SymbolFlags::CLASS, binding_name);
            if name.is_some() {
                self.classifiable_names.insert(binding_name);
            }
        }
        let Some(&symbol) = self.node_symbol.get(&node) else {
            return;
        };
        let prototype_symbol = self.symbols.alloc(
            SymbolFlags::PROPERTY | SymbolFlags::PROTOTYPE,
            EscapedName::internal("prototype"),
        );
        let existing_export = self
            .symbols
            .symbol(symbol)
            .exports()
            .get("prototype")
            .copied();
        if let Some(existing) = existing_export {
            if let Some(&first) = self.symbols.symbol(existing).declarations().first() {
                let diag = self.diagnostic_for_node(
                    first,
                    &diagnostics::Duplicate_identifier_0,
                    &[&"prototype"],
                );
                self.bind_diagnostics.push(diag);
            }
        }
        std::sync::Arc::make_mut(self.symbols.symbol_mut(symbol).exports_mut())
            .insert(EscapedName::internal("prototype"), prototype_symbol);
        self.symbols.symbol_mut(prototype_symbol).parent = Some(symbol);
    }

    /// tsc-port: bindEnumDeclaration @6.0.3
    /// tsc-hash: 239e65fd65113102205ad9ff4ef621b45f233cfcab2dc73dbaad75b3645f618f
    /// tsc-span: _tsc.js:45001-45003
    fn bind_enum_declaration(&mut self, node: NodeId) {
        let is_const = crate::node_util::get_combined_modifier_flags(self.source, node)
            .intersects(ModifierFlags::CONST);
        if is_const {
            self.bind_block_scoped_declaration(
                node,
                SymbolFlags::CONST_ENUM,
                SymbolFlags::CONST_ENUM_EXCLUDES,
            );
        } else {
            self.bind_block_scoped_declaration(
                node,
                SymbolFlags::REGULAR_ENUM,
                SymbolFlags::REGULAR_ENUM_EXCLUDES,
            );
        }
    }

    /// tsc-port: bindVariableDeclarationOrBindingElement @6.0.3
    /// tsc-hash: 4f9ece16f30dc33b03772113b03e5b4ac7f47c5767d2b4f214251e2706e1f194
    /// tsc-span: _tsc.js:45004-45020
    ///
    fn bind_variable_declaration_or_binding_element(&mut self, node: NodeId) {
        let name = name_field_of(self.source, node);
        self.check_strict_mode_eval_or_arguments(node, name);
        let Some(name) = name else {
            // A missing name still declares a __missing symbol via
            // getDeclarationName's None path.
            self.declare_symbol_and_add_to_symbol_table(
                node,
                SymbolFlags::FUNCTION_SCOPED_VARIABLE,
                SymbolFlags::FUNCTION_SCOPED_VARIABLE_EXCLUDES,
            );
            return;
        };
        if !is_binding_pattern(self.source, name) {
            let possible_variable_declaration =
                if kind_of(self.source, node) == SyntaxKind::BindingElement {
                    parent_of(self.source, node)
                        .and_then(|pattern| parent_of(self.source, pattern))
                        .unwrap_or(node)
                } else {
                    node
                };
            // tsgo IsVariableDeclarationInitializedToRequire (ast/utilities.go:
            // 2874-2903): an untyped, unexported JavaScript declaration
            // initialized to a bare `require("…")` (no property access) is an
            // alias.
            let bind_as_require_alias = self.is_in_js_file()
                && self
                    .bare_require_call_for_variable(possible_variable_declaration)
                    .is_some()
                && !self.declaration_has_type(possible_variable_declaration)
                && !crate::node_util::get_combined_modifier_flags(self.source, node)
                    .intersects(ModifierFlags::EXPORT);
            if bind_as_require_alias {
                self.declare_symbol_and_add_to_symbol_table(
                    node,
                    SymbolFlags::ALIAS,
                    SymbolFlags::ALIAS_EXCLUDES,
                );
            } else if is_block_or_catch_scoped(self.source, node) {
                self.bind_block_scoped_declaration(
                    node,
                    SymbolFlags::BLOCK_SCOPED_VARIABLE,
                    SymbolFlags::BLOCK_SCOPED_VARIABLE_EXCLUDES,
                );
            } else if is_part_of_parameter_declaration(self.source, node) {
                self.declare_symbol_and_add_to_symbol_table(
                    node,
                    SymbolFlags::FUNCTION_SCOPED_VARIABLE,
                    SymbolFlags::PARAMETER_EXCLUDES,
                );
            } else {
                self.declare_symbol_and_add_to_symbol_table(
                    node,
                    SymbolFlags::FUNCTION_SCOPED_VARIABLE,
                    SymbolFlags::FUNCTION_SCOPED_VARIABLE_EXCLUDES,
                );
            }
        }
    }

    /// tsc-port: isVariableDeclarationInitializedWithRequireHelper @6.0.3
    /// tsc-hash: 74a374493fdda8473ef9b2e1af5faef50f254e32608b55e9abaa08b2558f0a43
    /// tsc-span: _tsc.js:14948-14954
    ///
    /// The bare form (allowAccessedRequire false) that tsgo binds as an alias.
    fn bare_require_call_for_variable(&self, node: NodeId) -> Option<NodeId> {
        let initializer = match &self.source.arena.node(node).data() {
            NodeData::VariableDeclaration(data) => data.initializer?,
            _ => return None,
        };
        let NodeData::CallExpression(data) = &self.source.arena.node(initializer).data() else {
            return None;
        };
        if data
            .expression
            .and_then(|expression| id_text(self.source, expression))
            != Some("require")
        {
            return None;
        }
        let arguments = data.arguments?;
        let arguments = &self.source.arena.node_array(arguments).nodes;
        if arguments.len() != 1
            || !matches!(
                kind_of(self.source, arguments[0]),
                SyntaxKind::StringLiteral | SyntaxKind::NoSubstitutionTemplateLiteral
            )
        {
            return None;
        }
        Some(initializer)
    }

    /// tsc-port: bindParameter @6.0.3
    /// tsc-hash: bf7da5ad28542bd11a56b44230ae7af7fc900197d037f4c8a9b5170ed17370f2
    /// tsc-span: _tsc.js:45021-45037
    fn bind_parameter(&mut self, node: NodeId) {
        if kind_of(self.source, node) == SyntaxKind::JSDocParameterTag
            && self.container.is_none_or(|container| {
                kind_of(self.source, container) != SyntaxKind::JSDocSignature
            })
        {
            return;
        }
        let name = name_field_of(self.source, node);
        if !self.flags_of(node).intersects(NodeFlags::AMBIENT) {
            self.check_strict_mode_eval_or_arguments(node, name);
        }
        let is_pattern = name.is_some_and(|name| is_binding_pattern(self.source, name));
        if is_pattern {
            let index = parent_of(self.source, node)
                .and_then(|parent| self.parameter_index(parent, node))
                .unwrap_or(0);
            self.bind_anonymous_declaration(
                node,
                SymbolFlags::FUNCTION_SCOPED_VARIABLE,
                EscapedName::from_escaped_value(format!("__{index}").into()),
            );
        } else {
            self.declare_symbol_and_add_to_symbol_table(
                node,
                SymbolFlags::FUNCTION_SCOPED_VARIABLE,
                SymbolFlags::PARAMETER_EXCLUDES,
            );
        }
        let parent = parent_of(self.source, node);
        if let Some(parent) = parent {
            if is_parameter_property_declaration(self.source, node, parent) {
                if let Some(class_declaration) = parent_of(self.source, parent) {
                    if let Some(&class_symbol) = self.node_symbol.get(&class_declaration) {
                        let optional = if self.question_token_of(node).is_some() {
                            SymbolFlags::OPTIONAL
                        } else {
                            SymbolFlags::NONE
                        };
                        self.declare_symbol(
                            TableRef::Members(class_symbol),
                            Some(class_symbol),
                            node,
                            SymbolFlags::PROPERTY | optional,
                            SymbolFlags::PROPERTY_EXCLUDES,
                            false,
                            false,
                        );
                    }
                }
            }
        }
    }

    fn bind_jsdoc_property_like_tag(&mut self, node: NodeId) {
        let (is_bracketed, type_expression) = match &self.source.arena.node(node).data() {
            NodeData::JSDocPropertyTag(data) => (data.is_bracketed, data.type_expression),
            NodeData::JSDocParameterTag(data) => (data.is_bracketed, data.type_expression),
            _ => unreachable!("JSDoc property-like kind implies payload"),
        };
        let optional_type = type_expression
            .and_then(
                |expression| match &self.source.arena.node(expression).data() {
                    NodeData::JSDocTypeExpression(data) => data.r#type,
                    _ => None,
                },
            )
            .is_some_and(|r#type| kind_of(self.source, r#type) == SyntaxKind::JSDocOptionalType);
        self.declare_symbol_and_add_to_symbol_table(
            node,
            SymbolFlags::PROPERTY
                | if is_bracketed || optional_type {
                    SymbolFlags::OPTIONAL
                } else {
                    SymbolFlags::NONE
                },
            SymbolFlags::PROPERTY_EXCLUDES,
        );
    }

    fn parameter_index(&self, function: NodeId, parameter: NodeId) -> Option<usize> {
        let parameters = {
            let binding_node = self.source.arena.node(function);
            match binding_node.kind {
                SyntaxKind::FunctionDeclaration => {
                    let data = binding_node
                        .as_function_declaration()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::FunctionExpression => {
                    let data = binding_node
                        .as_function_expression()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::ArrowFunction => {
                    let data = binding_node
                        .as_arrow_function()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::MethodDeclaration => {
                    let data = binding_node
                        .as_method_declaration()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::MethodSignature => {
                    let data = binding_node
                        .as_method_signature()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::Constructor => {
                    let data = binding_node
                        .as_constructor()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::GetAccessor => {
                    let data = binding_node
                        .as_get_accessor()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::SetAccessor => {
                    let data = binding_node
                        .as_set_accessor()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::CallSignature => {
                    let data = binding_node
                        .as_call_signature()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::ConstructSignature => {
                    let data = binding_node
                        .as_construct_signature()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::IndexSignature => {
                    let data = binding_node
                        .as_index_signature()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::FunctionType => {
                    let data = binding_node
                        .as_function_type()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::JSDocFunctionType => {
                    let data = binding_node
                        .as_js_doc_function_type()
                        .expect("selected payload kind");
                    data.parameters
                }
                SyntaxKind::ConstructorType => {
                    let data = binding_node
                        .as_constructor_type()
                        .expect("selected payload kind");
                    data.parameters
                }
                _ => None,
            }
        }?;
        self.source
            .arena
            .node_array(parameters)
            .nodes
            .iter()
            .position(|&candidate| candidate == parameter)
    }

    /// tsc-port: bindFunctionDeclaration @6.0.3
    /// tsc-hash: 2a556f1803e3f631bf473a352283bc91fb02ada41b843473fc8a06004ad46e7e
    /// tsc-span: _tsc.js:45038-45051
    ///
    /// TypeScript 7 code is always strict: tsgo tracks no strict mode, and a
    /// function declaration is block scoped (binder/binder.go:1218-1224).
    fn bind_function_declaration(&mut self, node: NodeId) {
        if !self.source.is_declaration_file
            && !self.flags_of(node).intersects(NodeFlags::AMBIENT)
            && is_async_function(self.source, node)
        {
            self.emit_flags |= NodeFlags::HAS_ASYNC_FUNCTIONS.bits();
        }
        self.check_strict_mode_function_name(node);
        self.bind_block_scoped_declaration(
            node,
            SymbolFlags::FUNCTION,
            SymbolFlags::FUNCTION_EXCLUDES,
        );
        self.declare_reparsed_overloads(node);
    }

    /// tsgo reparses each `@overload` of a JavaScript function, method or
    /// constructor outside object literals into an overload declaration
    /// placed before its host (reparser.go:138-142, parser.go:612-631) and
    /// bound into the host's symbol, declared at the tag's name. The tag
    /// names join the symbol's declarations ahead of the host; the host
    /// stays the value declaration and the checker reads the overloads'
    /// signatures from their tags.
    fn declare_reparsed_overloads(&mut self, node: NodeId) {
        if !self.is_in_js_file() {
            return;
        }
        let Some(js_doc) = self.source.arena.node(node).js_doc() else {
            return;
        };
        let mut names = Vec::new();
        for &doc in self.source.arena.node_array(js_doc).nodes {
            let NodeData::JSDoc(data) = &self.source.arena.node(doc).data() else {
                continue;
            };
            let Some(tags) = data.tags else {
                continue;
            };
            for &tag in self.source.arena.node_array(tags).nodes {
                if let NodeData::JSDocOverloadTag(overload) = &self.source.arena.node(tag).data() {
                    if crate::hosted::reparsed_overload_host(self.source, tag) == Some(node) {
                        names.extend(overload.tag_name);
                    }
                }
            }
        }
        if names.is_empty() {
            return;
        }
        let Some(&symbol) = self.node_symbol.get(&node) else {
            return;
        };
        // Each overload declaration's symbol is the host's (tsgo's
        // `declareSymbol` sets it; `symbolMatchesSignature` reads it).
        for &name in &names {
            self.node_symbol.insert(name, symbol);
        }
        // An exported function's local symbol declares the overloads too
        // (tsgo binds each reparsed overload like the host: the local and
        // the export symbol), which completions in the module read.
        let export_symbol = self.symbols.symbol(symbol).export_symbol();
        let local_symbol = self
            .node_local_symbol
            .get(&node)
            .copied()
            .filter(|&local| local != symbol);
        for symbol in std::iter::once(symbol)
            .chain(export_symbol)
            .chain(local_symbol)
        {
            let mut declarations = self.symbols.symbol(symbol).declarations().to_vec();
            let index = declarations
                .iter()
                .position(|&declaration| declaration == node)
                .unwrap_or(declarations.len());
            declarations.splice(index..index, names.iter().copied());
            self.symbols.set_declarations_from(symbol, &declarations);
        }
    }

    /// tsc-port: bindFunctionExpression @6.0.3
    /// tsc-hash: 01b6497ed5815ff80fd5bdb32b371640583d697cfc9d808f59dfed502b81ceaa
    /// tsc-span: _tsc.js:45052-45064
    fn bind_function_expression(&mut self, node: NodeId) {
        if !self.source.is_declaration_file
            && !self.flags_of(node).intersects(NodeFlags::AMBIENT)
            && is_async_function(self.source, node)
        {
            self.emit_flags |= NodeFlags::HAS_ASYNC_FUNCTIONS.bits();
        }
        if let Some(current_flow) = self.current_flow {
            self.node_flow.insert(node, current_flow);
        }
        self.check_strict_mode_function_name(node);
        let binding_name = name_field_of(self.source, node)
            .and_then(|name| match &self.source.arena.node(name).data() {
                NodeData::Identifier(data) => Some(data.escaped_text),
                _ => None,
            })
            .unwrap_or_else(|| EscapedName::internal(InternalSymbolName::FUNCTION));
        self.bind_anonymous_declaration(node, SymbolFlags::FUNCTION, binding_name);
    }

    /// tsc-port: bindPropertyOrMethodOrAccessor @6.0.3
    /// tsc-hash: f1170d680a75a3d43f4e30744734b434403b51a00a5518133961d5cce7a77f4f
    /// tsc-span: _tsc.js:45065-45073
    fn bind_property_or_method_or_accessor(
        &mut self,
        node: NodeId,
        symbol_flags: SymbolFlags,
        symbol_excludes: SymbolFlags,
    ) {
        if !self.source.is_declaration_file
            && !self.flags_of(node).intersects(NodeFlags::AMBIENT)
            && is_async_function(self.source, node)
        {
            self.emit_flags |= NodeFlags::HAS_ASYNC_FUNCTIONS.bits();
        }
        if let Some(current_flow) = self.current_flow {
            if is_object_literal_or_class_expression_method_or_accessor(self.source, node) {
                self.node_flow.insert(node, current_flow);
            }
        }
        if has_dynamic_name(self.source, node) {
            self.bind_anonymous_declaration(
                node,
                symbol_flags,
                EscapedName::internal(InternalSymbolName::COMPUTED),
            );
        } else {
            self.declare_symbol_and_add_to_symbol_table(node, symbol_flags, symbol_excludes);
        }
    }

    /// tsc-port: bindTypeParameter @6.0.3
    /// tsc-hash: d9ebdb8d11003cd97969f00e4e4b7b32890cc8cfc66be6ee5ea25c7e84621a2f
    /// tsc-span: _tsc.js:45078-45115
    fn bind_type_parameter(&mut self, node: NodeId) {
        let parent = parent_of(self.source, node);
        if parent.is_some_and(|parent| kind_of(self.source, parent) == SyntaxKind::JSDocTemplateTag)
        {
            // tsgo has a `@template` type parameter only where its reparser
            // puts one: in a typedef or callback of the same comment, or in
            // the type parameters of the function or class the comment hosts
            // (reparser.go gatherTypeParameters). Anywhere else it is inert.
            let tag = parent.expect("checked JSDoc template parent");
            match self.effective_container_for_jsdoc_template_tag(tag) {
                Some(container)
                    if matches!(
                        kind_of(self.source, container),
                        SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
                    ) =>
                {
                    // A class's type parameters are members, as written ones
                    // are; the class is the binder's container here.
                    self.declare_symbol_and_add_to_symbol_table(
                        node,
                        SymbolFlags::TYPE_PARAMETER,
                        SymbolFlags::TYPE_PARAMETER_EXCLUDES,
                    );
                }
                Some(container) => {
                    // Deliberately no addToContainerChain: tsc creates this
                    // locals table directly for JSDoc/infer type parameters.
                    self.locals_entry(container);
                    let symbol = self.declare_symbol(
                        TableRef::Locals(container),
                        None,
                        node,
                        SymbolFlags::TYPE_PARAMETER,
                        SymbolFlags::TYPE_PARAMETER_EXCLUDES,
                        false,
                        false,
                    );
                    // tsgo gives every reparsed `@overload` of the comment all
                    // of its `@template`s (reparser.go gatherTypeParameters);
                    // the one symbol also sits in a table of the comment, which
                    // a name in any of its overloads reaches (the checker's
                    // overload signatures are instantiations of this symbol's
                    // type, so a second symbol would split them).
                    if let Some(document) =
                        crate::hosted::overload_template_comment(self.source, tag)
                    {
                        if document != container {
                            let name = self.symbols.symbol(symbol).escaped_name;
                            self.locals_entry(document).insert(name, symbol);
                        }
                    }
                }
                None => {}
            }
            return;
        }
        let in_infer_type =
            parent.is_some_and(|parent| kind_of(self.source, parent) == SyntaxKind::InferType);
        if in_infer_type {
            let container = self.get_infer_type_container(parent.unwrap());
            match container {
                Some(container) => {
                    // tsc: container.locals ??= createSymbolTable() —
                    // WITHOUT addToContainerChain.
                    self.locals_entry(container);
                    self.declare_symbol(
                        TableRef::Locals(container),
                        None,
                        node,
                        SymbolFlags::TYPE_PARAMETER,
                        SymbolFlags::TYPE_PARAMETER_EXCLUDES,
                        false,
                        false,
                    );
                }
                None => {
                    let name = self
                        .get_declaration_name(node)
                        .unwrap_or_else(|| EscapedName::internal(InternalSymbolName::MISSING));
                    self.bind_anonymous_declaration(node, SymbolFlags::TYPE_PARAMETER, name);
                }
            }
        } else {
            self.declare_symbol_and_add_to_symbol_table(
                node,
                SymbolFlags::TYPE_PARAMETER,
                SymbolFlags::TYPE_PARAMETER_EXCLUDES,
            );
        }
    }

    /// tsgo (TypeScript 7.1): the declaration whose type parameters a
    /// `@template` tag's become — a `@typedef` or `@callback` of the same
    /// comment, else the function or class the comment's tags are hosted on
    /// when the reparser gave it the comment's template list
    /// (reparser.go:297-344, 457-475).
    fn effective_container_for_jsdoc_template_tag(&self, node: NodeId) -> Option<NodeId> {
        let parent = parent_of(self.source, node)?;
        if let NodeData::JSDoc(data) = &self.source.arena.node(parent).data() {
            if let Some(tags) = data.tags {
                if let Some(alias) = self
                    .source
                    .arena
                    .node_array(tags)
                    .nodes
                    .iter()
                    .copied()
                    .find(|&tag| is_jsdoc_type_alias(self.source, tag))
                {
                    return Some(alias);
                }
            }
        }
        crate::hosted::template_tag_host(self.source, node)
            .or_else(|| crate::hosted::overload_template_comment(self.source, node))
    }

    /// tsc-port: getInferTypeContainer @6.0.3
    /// tsc-hash: 58dbf69909f3a2c6662d414bdd2b22d8e07f5acd25592c5c2c62d80fb98f3877
    /// tsc-span: _tsc.js:45074-45077
    fn get_infer_type_container(&self, node: NodeId) -> Option<NodeId> {
        let mut current = Some(node);
        while let Some(n) = current {
            if let Some(parent) = parent_of(self.source, n) {
                if let Some(data) = self.source.arena.node(parent).as_conditional_type() {
                    if data.extends_type == Some(n) {
                        return Some(parent);
                    }
                }
            }
            current = parent_of(self.source, n);
        }
        None
    }

    // ---- assignment-declaration classification and binding ----

    /// tsc-port: getAssignmentDeclarationKind @6.0.3
    /// tsc-hash: 86ed418c050973f93d14271122ba9f948961e1e038e6c338eb6df19543402bd2
    /// tsc-span: _tsc.js:15055-15058
    pub fn get_assignment_declaration_kind(&self, expr: NodeId) -> AssignmentDeclarationKind {
        get_assignment_declaration_kind(self.source, expr)
    }

    /// tsgo-port: bindExpandoPropertyAssignment @7.1 (binder.go:1027-1033):
    /// a Property or Object.defineProperty assignment declaration binds after
    /// the whole file, in the container it was seen in.
    fn bind_expando_property_assignment(&mut self, node: NodeId) {
        self.expando_assignments
            .push((node, self.container, self.block_scope_container));
    }

    /// tsgo-port: bindDeferredExpandoAssignments @7.1 (binder.go:1035-1041).
    fn bind_deferred_expando_assignments(&mut self) {
        let assignments = std::mem::take(&mut self.expando_assignments);
        let save_container = self.container;
        let save_block_scope_container = self.block_scope_container;
        for (node, container, block_scope_container) in assignments {
            self.container = container;
            self.block_scope_container = block_scope_container;
            self.bind_deferred_expando_assignment(node);
        }
        self.container = save_container;
        self.block_scope_container = save_block_scope_container;
    }

    /// tsgo-port: bindDeferredExpandoAssignment @7.1 (binder.go:1058-1076).
    ///
    /// The target entity is looked up without creating symbols (no implicit
    /// namespaces) and must have an initializer symbol (getInitializerSymbol).
    /// A dynamic name is late bound; otherwise a Property|Assignment member
    /// is declared on the initializer symbol's exports, only when no
    /// non-expando declaration has that name. The declaration is the
    /// assignment (or call) itself.
    fn bind_deferred_expando_assignment(&mut self, node: NodeId) {
        let parent = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::BinaryExpression => {
                    let data = binding_node
                        .as_binary_expression()
                        .expect("selected payload kind");
                    data.left
                        .and_then(|left| access_expression_of(self.source, left))
                }
                SyntaxKind::CallExpression => {
                    let data = binding_node
                        .as_call_expression()
                        .expect("selected payload kind");
                    data.arguments.and_then(|arguments| {
                        self.source
                            .arena
                            .node_array(arguments)
                            .nodes
                            .first()
                            .copied()
                    })
                }
                _ => None,
            }
        };
        let Some(parent) = parent else { return };
        let symbol = self
            .block_scope_container
            .and_then(|container| self.lookup_entity(parent, container))
            .or_else(|| {
                self.container
                    .and_then(|container| self.lookup_entity(parent, container))
            });
        let Some(symbol) = self.get_initializer_symbol(symbol) else {
            return;
        };
        if has_dynamic_name(self.source, node) {
            self.bind_anonymous_declaration(
                node,
                SymbolFlags::PROPERTY | SymbolFlags::ASSIGNMENT,
                EscapedName::internal(InternalSymbolName::COMPUTED),
            );
            self.add_late_bound_assignment_declaration_to_symbol(node, Some(symbol));
            return;
        }
        let Some(name) = self.get_declaration_name(node) else {
            return;
        };
        let existing = self.symbols.symbol(symbol).exports().get(name).copied();
        if existing.is_none_or(|existing| {
            self.symbols
                .symbol(existing)
                .flags
                .intersects(SymbolFlags::ASSIGNMENT)
        }) {
            self.declare_symbol(
                TableRef::Exports(symbol),
                Some(symbol),
                node,
                SymbolFlags::PROPERTY | SymbolFlags::ASSIGNMENT,
                SymbolFlags::PROPERTY_EXCLUDES,
                false,
                false,
            );
        }
    }

    /// tsgo-port: lookupEntity @7.1 (binder.go:1274-1292), as the deferred
    /// pass sees it: an identifier is looked up in `container` alone; a
    /// `this.p` target finds nothing (the pass runs with no `this`
    /// container); `E.p` is the `p` export of E's initializer symbol.
    fn lookup_entity(&self, node: NodeId, container: NodeId) -> Option<SymbolId> {
        if let Some(data) = self.source.arena.node(node).as_identifier() {
            return self.lookup_name(data.escaped_text, container);
        }
        let expression = access_expression_of(self.source, node)?;
        if kind_of(self.source, expression) == SyntaxKind::ThisKeyword {
            return None;
        }
        let symbol = self.get_initializer_symbol(self.lookup_entity(expression, container))?;
        let name = get_element_or_property_access_name(self.source, node)?;
        self.symbols.symbol(symbol).exports().get(name).copied()
    }

    /// tsgo-port: lookupName @7.1 (binder.go:1294-1304): the container's
    /// local (its export symbol when it has one), else the export of that
    /// name on the container's own symbol.
    fn lookup_name(&self, name: EscapedName, container: NodeId) -> Option<SymbolId> {
        if let Some(&local) = self
            .locals
            .get(&container)
            .and_then(|locals| locals.get(name))
        {
            return Some(self.symbols.symbol(local).export_symbol().unwrap_or(local));
        }
        let container_symbol = self.node_symbol.get(&container).copied()?;
        self.symbols
            .symbol(container_symbol)
            .exports()
            .get(name)
            .copied()
    }

    /// tsgo-port: getInitializerSymbol @7.1 (binder.go:1096-1121): the
    /// symbol that receives expando members. A function declaration (or a
    /// JavaScript class declaration) is its own; a `const` (or JavaScript)
    /// variable, or a JavaScript assignment declaration, hands over to its
    /// expando initializer's symbol; anything else (a TypeScript class, a
    /// namespace, an enum, a `let`) takes no expandos.
    fn get_initializer_symbol(&self, symbol: Option<SymbolId>) -> Option<SymbolId> {
        let declaration = self.symbols.symbol(symbol?).value_declaration?;
        let in_js = self.is_in_js_file();
        match &self.source.arena.node(declaration).data() {
            NodeData::FunctionDeclaration(_) => symbol,
            NodeData::ClassDeclaration(_) if in_js => symbol,
            NodeData::VariableDeclaration(data) => {
                let is_const = parent_of(self.source, declaration).is_some_and(|list| {
                    crate::node_util::node_flags(self.source, list).intersects(NodeFlags::CONST)
                });
                if !is_const && !in_js {
                    return None;
                }
                let initializer = data.initializer?;
                self.is_expando_initializer(declaration, initializer)
                    .then(|| self.node_symbol.get(&initializer).copied())
                    .flatten()
            }
            NodeData::BinaryExpression(data) if in_js => {
                let initializer = data.right?;
                self.is_expando_initializer(declaration, initializer)
                    .then(|| self.node_symbol.get(&initializer).copied())
                    .flatten()
            }
            _ => None,
        }
    }

    /// tsgo-port: IsExpandoInitializer @7.1 (ast/utilities.go:4178-4189): a
    /// function expression or arrow function; in JavaScript also a class
    /// expression, or an empty object literal when the declaration has no
    /// type (a JSDoc `@type` counts, as tsgo reparses it into the type).
    fn is_expando_initializer(&self, declaration: NodeId, initializer: NodeId) -> bool {
        match &self.source.arena.node(initializer).data() {
            NodeData::FunctionExpression(_) | NodeData::ArrowFunction(_) => true,
            _ if !self.is_in_js_file() => false,
            NodeData::ClassExpression(_) => true,
            NodeData::ObjectLiteralExpression(data) => {
                data.properties.is_none_or(|properties| {
                    self.source.arena.node_array(properties).nodes.is_empty()
                }) && !self.declaration_has_type(declaration)
            }
            _ => false,
        }
    }

    /// tsgo `declaration.Type()` for an expando host: its type annotation,
    /// where a JavaScript `@type` tag counts (tsgo reparses the tag into the
    /// declaration's type).
    fn declaration_has_type(&self, declaration: NodeId) -> bool {
        matches!(
            &self.source.arena.node(declaration).data(),
            NodeData::VariableDeclaration(data) if data.r#type.is_some()
        ) || crate::hosted::jsdoc_hosted(self.source)
            .type_of(declaration)
            .is_some()
    }

    fn set_common_js_module_indicator(&mut self, node: NodeId) -> bool {
        if self
            .source
            .external_module_indicator
            .is_some_and(|indicator| indicator != self.source.root)
        {
            return false;
        }
        if self.common_js_module_indicator.is_none() {
            self.common_js_module_indicator = Some(node);
            if self.source.external_module_indicator.is_none() {
                self.bind_source_file_as_external_module();
            }
        }
        true
    }

    fn file_symbol(&self) -> Option<SymbolId> {
        self.node_symbol.get(&self.source.root).copied()
    }

    /// tsgo-port: bindModuleExportsAssignment @7.1 (binder.go:1018-1025):
    /// `module.exports = X` declares the file's `export=`, an alias when X is
    /// an entity name or class expression and a property otherwise.
    fn bind_module_exports_assignment(&mut self, node: NodeId) {
        if !self.set_common_js_module_indicator(node) {
            return;
        }
        let Some(file_symbol) = self.file_symbol() else {
            return;
        };
        let Some(right) = (match &self.source.arena.node(node).data() {
            NodeData::BinaryExpression(data) => data.right,
            _ => None,
        }) else {
            return;
        };
        let flags = if self.is_aliasable_expression(right) {
            SymbolFlags::ALIAS
        } else {
            SymbolFlags::PROPERTY
        };
        let symbol = self.declare_symbol(
            TableRef::Exports(file_symbol),
            Some(file_symbol),
            node,
            flags,
            SymbolFlags::NONE,
            false,
            false,
        );
        self.set_value_declaration(symbol, node);
    }

    /// tsgo-port: bindExportsOrObjectDefineProperty @7.1 (binder.go:1088-1094):
    /// `exports.p = X`, `module.exports.p = X` and
    /// `Object.defineProperty(exports, "p", ...)` declare `p` on the file's
    /// exports, an alias when X is an entity name or class expression and a
    /// function-scoped variable otherwise; the assignment (or call) is the
    /// declaration.
    fn bind_exports_or_object_define_property(&mut self, node: NodeId) {
        if !self.set_common_js_module_indicator(node) {
            return;
        }
        let Some(file_symbol) = self.file_symbol() else {
            return;
        };
        let is_alias = match &self.source.arena.node(node).data() {
            NodeData::BinaryExpression(data) => data
                .right
                .is_some_and(|right| self.is_aliasable_expression(right)),
            _ => false,
        };
        let flags = if is_alias {
            SymbolFlags::ALIAS
        } else {
            SymbolFlags::FUNCTION_SCOPED_VARIABLE
        };
        self.declare_symbol(
            TableRef::Exports(file_symbol),
            Some(file_symbol),
            node,
            flags,
            SymbolFlags::FUNCTION_SCOPED_VARIABLE_EXCLUDES,
            false,
            false,
        );
    }

    /// tsgo bindContainer's source-file tail (binder.go:1607-1622): a
    /// JavaScript file with a CommonJS indicator declares `module` and
    /// `exports` (declareCommonJSVariable); an external or CommonJS module
    /// promotes its type and namespace exports onto its `export=`
    /// (bindCommonJSTypeExports).
    fn bind_common_js_file_tail(&mut self) {
        if self.is_in_js_file() && self.common_js_module_indicator.is_some() {
            self.declare_common_js_variable("module");
            self.declare_common_js_variable("exports");
        }
        if self.source.external_module_indicator.is_some()
            || self.common_js_module_indicator.is_some()
        {
            if let Some(file_symbol) = self.file_symbol() {
                self.bind_common_js_type_exports(file_symbol);
            }
        }
    }

    /// tsgo-port: declareCommonJSVariable @7.1 (binder.go:1628-1644): unless
    /// the file declares it, `module` / `exports` is a function-scoped
    /// ModuleExports variable whose declaration is the source file; `module`
    /// has an `exports` member of the same kind.
    fn declare_common_js_variable(&mut self, name: &'static str) {
        let root = self.source.root;
        self.ensure_locals(root);
        let escaped = EscapedName::internal(name);
        if self
            .locals
            .get(&root)
            .is_some_and(|locals| locals.get(escaped).is_some())
        {
            return;
        }
        let symbol = self.symbols.alloc(
            SymbolFlags::FUNCTION_SCOPED_VARIABLE | SymbolFlags::MODULE_EXPORTS,
            escaped,
        );
        self.symbols.push_declaration(symbol, root);
        self.symbols.symbol_mut(symbol).value_declaration = Some(root);
        if name == "module" {
            let exports_name = EscapedName::internal("exports");
            let exports = self.symbols.alloc(
                SymbolFlags::MODULE_EXPORTS | SymbolFlags::PROPERTY,
                exports_name,
            );
            self.symbols.push_declaration(exports, root);
            {
                let data = self.symbols.symbol_mut(exports);
                data.value_declaration = Some(root);
                data.parent = Some(symbol);
            }
            std::sync::Arc::make_mut(self.symbols.symbol_mut(symbol).members_mut())
                .insert(exports_name, exports);
        }
        self.locals
            .get_mut(&root)
            .expect("ensured above")
            .insert(escaped, symbol);
    }

    /// tsgo-port: bindCommonJSTypeExports @7.1 (binder.go:1043-1056): with an
    /// `export=`, every other export with a type or namespace meaning is also
    /// an export of the `export=` symbol, which becomes a namespace module.
    pub(crate) fn bind_common_js_type_exports(&mut self, module_symbol: SymbolId) {
        let exports = std::sync::Arc::clone(self.symbols.symbol(module_symbol).exports());
        let Some(&export_equals) =
            exports.get(tsc_types::known_name!(InternalSymbolName::EXPORT_EQUALS))
        else {
            return;
        };
        for (&name, &symbol) in exports.iter() {
            if symbol == export_equals
                || !self
                    .symbols
                    .symbol(symbol)
                    .flags
                    .intersects(SymbolFlags::TYPE | SymbolFlags::NAMESPACE)
            {
                continue;
            }
            std::sync::Arc::make_mut(self.symbols.symbol_mut(export_equals).exports_mut())
                .insert(name, symbol);
            self.symbols.symbol_mut(export_equals).flags |= SymbolFlags::NAMESPACE_MODULE;
        }
    }

    fn bind_this_property_assignment(&mut self, node: NodeId) {
        let has_private_identifier = match &self.source.arena.node(node).data() {
            NodeData::BinaryExpression(data) => data.left.is_some_and(|left| {
                kind_of(self.source, left) == SyntaxKind::PropertyAccessExpression
                    && name_field_of(self.source, left).is_some_and(|name| {
                        kind_of(self.source, name) == SyntaxKind::PrivateIdentifier
                    })
            }),
            NodeData::PropertyAccessExpression(data) => data
                .name
                .is_some_and(|name| kind_of(self.source, name) == SyntaxKind::PrivateIdentifier),
            _ => false,
        };
        if !self.is_in_js_file() || has_private_identifier {
            return;
        }
        let Some(this_container) = self.get_this_container(node) else {
            return;
        };
        match kind_of(self.source, this_container) {
            // tsgo bindThisPropertyAssignment (TypeScript 7.1): a plain
            // function is not a constructor (`// !!! constructor functions`).
            SyntaxKind::FunctionDeclaration | SyntaxKind::FunctionExpression => {}
            SyntaxKind::Constructor
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
            | SyntaxKind::ClassStaticBlockDeclaration => {
                let Some(containing_class) = parent_of(self.source, this_container) else {
                    return;
                };
                let Some(class_symbol) = self.node_symbol.get(&containing_class).copied() else {
                    return;
                };
                let table = if kind_of(self.source, this_container)
                    == SyntaxKind::ClassStaticBlockDeclaration
                    || crate::node_util::has_syntactic_modifier(
                        self.source,
                        this_container,
                        ModifierFlags::STATIC,
                    ) {
                    TableRef::Exports(class_symbol)
                } else {
                    TableRef::Members(class_symbol)
                };
                if has_dynamic_name(self.source, node) {
                    self.bind_dynamically_named_this_property_assignment(node, class_symbol, table);
                } else {
                    self.declare_symbol(
                        table,
                        Some(class_symbol),
                        node,
                        SymbolFlags::PROPERTY | SymbolFlags::ASSIGNMENT,
                        SymbolFlags::NONE,
                        true,
                        false,
                    );
                }
            }
            // tsgo: the source file is not a this-container, so a top-level
            // `this.x = ...` declares nothing.
            SyntaxKind::SourceFile => {}
            SyntaxKind::ModuleDeclaration => {}
            _ => {}
        }
    }

    /// tsc-port: bindDynamicallyNamedThisPropertyAssignment/addLateBoundAssignmentDeclarationToSymbol @6.0.3
    /// tsc-hash: 65b038e874010506c9bd51f193b9af9a5e664418aacc34b81ae556495ca9a197
    /// tsc-span: _tsc.js:44733-44749
    fn bind_dynamically_named_this_property_assignment(
        &mut self,
        node: NodeId,
        symbol: SymbolId,
        table: TableRef,
    ) {
        self.declare_symbol(
            table,
            Some(symbol),
            node,
            SymbolFlags::PROPERTY,
            SymbolFlags::NONE,
            true,
            true,
        );
        self.add_late_bound_assignment_declaration_to_symbol(node, Some(symbol));
    }

    fn add_late_bound_assignment_declaration_to_symbol(
        &mut self,
        node: NodeId,
        symbol: Option<SymbolId>,
    ) {
        if let Some(symbol) = symbol {
            self.symbols
                .symbol_mut(symbol)
                .extras_mut()
                .assignment_declaration_members
                .insert(node, node);
        }
    }

    fn get_this_container(&self, node: NodeId) -> Option<NodeId> {
        let mut current = parent_of(self.source, node);
        while let Some(candidate) = current {
            match kind_of(self.source, candidate) {
                SyntaxKind::ArrowFunction => {}
                SyntaxKind::FunctionDeclaration
                | SyntaxKind::FunctionExpression
                | SyntaxKind::Constructor
                | SyntaxKind::PropertyDeclaration
                | SyntaxKind::MethodDeclaration
                | SyntaxKind::GetAccessor
                | SyntaxKind::SetAccessor
                | SyntaxKind::ClassStaticBlockDeclaration
                | SyntaxKind::SourceFile
                | SyntaxKind::ModuleDeclaration => return Some(candidate),
                _ => {}
            }
            current = parent_of(self.source, candidate);
        }
        None
    }

    fn bind_call_expression(&mut self, node: NodeId) {
        if self.common_js_module_indicator.is_some() {
            return;
        }
        let NodeData::CallExpression(data) = &self.source.arena.node(node).data() else {
            return;
        };
        let Some(expression) = data.expression else {
            return;
        };
        let has_one_argument = data
            .arguments
            .is_some_and(|arguments| self.source.arena.node_array(arguments).nodes.len() == 1);
        if has_one_argument && id_text(self.source, expression) == Some("require") {
            self.set_common_js_module_indicator(node);
        }
    }

    fn is_aliasable_expression(&self, node: NodeId) -> bool {
        is_entity_name_expression(self.source, node)
            || kind_of(self.source, node) == SyntaxKind::ClassExpression
    }

    // ---- strict-mode + contextual checks ----

    /// tsc-port: checkContextualIdentifier @6.0.3
    /// tsc-hash: bb7e4c3b7f001003aaee8702d1cd665931bc9e9330249a70a8fbf33aca674a3c
    /// tsc-span: _tsc.js:44104-44122
    ///
    /// OBSERVABLE gate: fires only when file.parseDiagnostics is EMPTY.
    #[inline(never)]
    fn check_contextual_identifier(&mut self, node: NodeId) {
        if !self.source.parse_diagnostics.is_empty() {
            return;
        }
        let flags = self.flags_of(node);
        // NodeFlags.JSDoc = 16777216 (unnamed in the generated table).
        if flags.intersects(NodeFlags::AMBIENT) || flags.intersects(NodeFlags::from_bits(16777216))
        {
            return;
        }
        let escaped_text = match &self.source.arena.node(node).data() {
            NodeData::Identifier(data) => data.escaped_text,
            _ => return,
        };
        let Some(original_keyword_kind) = tsc_syntax::keyword_kind(escaped_text.identifier_text())
        else {
            return;
        };
        let keyword = original_keyword_kind as u16;
        // Only these names can produce a contextual-identifier diagnostic.
        // Ordinary names need neither the parent/name walk nor a display string.
        if !(keyword >= SyntaxKind::ImplementsKeyword as u16
            && keyword <= SyntaxKind::YieldKeyword as u16
            || original_keyword_kind == SyntaxKind::AwaitKeyword)
        {
            return;
        }
        if is_identifier_name(self.source, node) {
            return;
        }
        let display = declaration_name_to_string(self.source, Some(node));
        if keyword >= SyntaxKind::ImplementsKeyword as u16
            && keyword <= SyntaxKind::YieldKeyword as u16
        {
            let message = self.get_strict_mode_identifier_message(node);
            let diag = self.diagnostic_for_node(node, message, &[&display]);
            self.bind_diagnostics.push(diag);
        } else if original_keyword_kind == SyntaxKind::AwaitKeyword {
            if self.source.external_module_indicator.is_some()
                && is_in_top_level_context(self.source, node)
            {
                let diag = self.diagnostic_for_node(
                    node,
                    &diagnostics::Identifier_expected_0_is_a_reserved_word_at_the_top_level_of_a_module,
                    &[&display],
                );
                self.bind_diagnostics.push(diag);
            } else if flags.intersects(NodeFlags::AWAIT_CONTEXT) {
                let diag = self.diagnostic_for_node(
                    node,
                    &diagnostics::Identifier_expected_0_is_a_reserved_word_that_cannot_be_used_here,
                    &[&display],
                );
                self.bind_diagnostics.push(diag);
            }
        } else if original_keyword_kind == SyntaxKind::YieldKeyword
            && flags.intersects(NodeFlags::YIELD_CONTEXT)
        {
            let diag = self.diagnostic_for_node(
                node,
                &diagnostics::Identifier_expected_0_is_a_reserved_word_that_cannot_be_used_here,
                &[&display],
            );
            self.bind_diagnostics.push(diag);
        }
    }

    /// tsc-port: getStrictModeIdentifierMessage @6.0.3
    /// tsc-hash: aece6de44d126b31b95dbbb031ff3c3874a55b1200167173164344db50bd311d
    /// tsc-span: _tsc.js:44123-44131
    fn get_strict_mode_identifier_message(&self, node: NodeId) -> &'static DiagnosticMessage {
        if get_containing_class(self.source, node).is_some() {
            return &diagnostics::Identifier_expected_0_is_a_reserved_word_in_strict_mode_Class_definitions_are_automatically_in_strict_mode;
        }
        if self.source.external_module_indicator.is_some() {
            return &diagnostics::Identifier_expected_0_is_a_reserved_word_in_strict_mode_Modules_are_automatically_in_strict_mode;
        }
        &diagnostics::Identifier_expected_0_is_a_reserved_word_in_strict_mode
    }

    /// tsc-port: checkPrivateIdentifier @6.0.3
    /// tsc-hash: cb3994b9221228cee285a1fdf2ec491cb1055f29567cd50e8ab61460a32df228
    /// tsc-span: _tsc.js:44132-44138
    fn check_private_identifier(&mut self, node: NodeId) {
        let escaped_text = match &self.source.arena.node(node).data() {
            NodeData::PrivateIdentifier(data) => data.escaped_text.identifier_text(),
            _ => return,
        };
        if escaped_text == "#constructor" && self.source.parse_diagnostics.is_empty() {
            let display = declaration_name_to_string(self.source, Some(node));
            let diag = self.diagnostic_for_node(
                node,
                &diagnostics::constructor_is_a_reserved_word,
                &[&display],
            );
            self.bind_diagnostics.push(diag);
        }
    }

    /// tsc-port: checkStrictModeBinaryExpression @6.0.3
    /// tsc-hash: 351653abd86c1f9c51244ccc3f4d53ba8185b945c34fad7b984cb5247e49c343
    /// tsc-span: _tsc.js:44139-44143
    fn check_strict_mode_binary_expression(&mut self, node: NodeId) {
        let (left, operator) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::BinaryExpression => {
                    let data = binding_node
                        .as_binary_expression()
                        .expect("selected payload kind");
                    (
                        data.left,
                        data.operator_token
                            .map(|token| kind_of(self.source, token))
                            .unwrap_or(SyntaxKind::Unknown),
                    )
                }
                _ => return,
            }
        };
        if let Some(left) = left {
            if crate::node_util::is_left_hand_side_expression(self.source, left)
                && is_assignment_operator(operator)
            {
                self.check_strict_mode_eval_or_arguments(node, Some(left));
            }
        }
    }

    /// tsc-port: checkStrictModeCatchClause @6.0.3
    /// tsc-hash: aeaf9cdd1a2cdbae129c915bed2f44aa252461e410130d0d9d6ff014c719be46
    /// tsc-span: _tsc.js:44144-44148
    fn check_strict_mode_catch_clause(&mut self, node: NodeId) {
        let variable_declaration = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::CatchClause => {
                    let data = binding_node
                        .as_catch_clause()
                        .expect("selected payload kind");
                    data.variable_declaration
                }
                _ => None,
            }
        };
        if let Some(variable_declaration) = variable_declaration {
            let name = name_field_of(self.source, variable_declaration);
            self.check_strict_mode_eval_or_arguments(node, name);
        }
    }

    /// tsc-port: checkStrictModeDeleteExpression @6.0.3
    /// tsc-hash: 2d8f2e480393280022cdc7db903f5a4fd6d04ab2fd241b494a368db2af099156
    /// tsc-span: _tsc.js:44149-44154
    fn check_strict_mode_delete_expression(&mut self, node: NodeId) {
        let expression = match &self.source.arena.node(node).data() {
            NodeData::DeleteExpression(data) => data.expression,
            _ => None,
        };
        if let Some(expression) = expression {
            if kind_of(self.source, expression) == SyntaxKind::Identifier {
                let (start, end) = get_error_span_for_node(self.source, expression);
                self.push_file_diagnostic(
                    start,
                    end,
                    &diagnostics::delete_cannot_be_called_on_an_identifier_in_strict_mode,
                    &[],
                );
            }
        }
    }

    /// tsc-port: checkStrictModeEvalOrArguments @6.0.3
    /// tsc-hash: 85b1a51d861b2a8d86ecfc97f3bd5fc60af791fd808909776e11cfffc56438d7
    /// tsc-span: _tsc.js:44158-44166
    fn check_strict_mode_eval_or_arguments(&mut self, context_node: NodeId, name: Option<NodeId>) {
        let Some(name) = name else { return };
        let Some(data) = self.source.arena.node(name).as_identifier() else {
            return;
        };
        // tsc isEvalOrArgumentsIdentifier (44155).
        if data.escaped_text != "eval" && data.escaped_text != "arguments" {
            return;
        }
        let display = id_text(self.source, name).unwrap_or_default().to_owned();
        let (start, end) = get_error_span_for_node(self.source, name);
        let message = self.get_strict_mode_eval_or_arguments_message(context_node);
        self.push_file_diagnostic(start, end, message, &[&display]);
    }

    /// tsc-port: getStrictModeEvalOrArgumentsMessage @6.0.3
    /// tsc-hash: 96cc116e4ca3216df57b423c508dfcd95a8198ff02403c705fdb8124119d3364
    /// tsc-span: _tsc.js:44167-44175
    fn get_strict_mode_eval_or_arguments_message(
        &self,
        node: NodeId,
    ) -> &'static DiagnosticMessage {
        if get_containing_class(self.source, node).is_some() {
            return &diagnostics::Code_contained_in_a_class_is_evaluated_in_JavaScript_s_strict_mode_which_does_not_allow_this_use_of_0_For_more_information_see_https_developer_mozilla_org_en_US_docs_Web_JavaScript_Reference_Strict_mode;
        }
        if self.source.external_module_indicator.is_some() {
            return &diagnostics::Invalid_use_of_0_Modules_are_automatically_in_strict_mode;
        }
        &diagnostics::Invalid_use_of_0_in_strict_mode
    }

    /// tsc-port: checkStrictModeFunctionName @6.0.3
    /// tsc-hash: 9085ec6898587e78da1d200e5c23632041cb6a8e59ce6facdcfd8120de6f59a3
    /// tsc-span: _tsc.js:44176-44180
    fn check_strict_mode_function_name(&mut self, node: NodeId) {
        if !self.flags_of(node).intersects(NodeFlags::AMBIENT) {
            let name = name_field_of(self.source, node);
            self.check_strict_mode_eval_or_arguments(node, name);
        }
    }

    /// tsc-port: checkStrictModePostfixUnaryExpression @6.0.3
    /// tsc-hash: e0ab6b73ec19c15fa6454693398d05ddf4e44c0e2bdefd38b0a7155d44bd9f5d
    /// tsc-span: _tsc.js:44198-44202
    fn check_strict_mode_postfix_unary_expression(&mut self, node: NodeId) {
        let operand = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::PostfixUnaryExpression => {
                    let data = binding_node
                        .as_postfix_unary_expression()
                        .expect("selected payload kind");
                    data.operand
                }
                _ => None,
            }
        };
        self.check_strict_mode_eval_or_arguments(node, operand);
    }

    /// tsc-port: checkStrictModePrefixUnaryExpression @6.0.3
    /// tsc-hash: 056a7fd1afe468b27ee376391672bf14333f4a94593979b8d5acda5500b8b087
    /// tsc-span: _tsc.js:44203-44209
    fn check_strict_mode_prefix_unary_expression(&mut self, node: NodeId) {
        if let Some(data) = self.source.arena.node(node).as_prefix_unary_expression() {
            if matches!(
                data.operator,
                SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
            ) {
                let operand = data.operand;
                self.check_strict_mode_eval_or_arguments(node, operand);
            }
        }
    }

    /// tsc-port: checkStrictModeWithStatement @6.0.3
    /// tsc-hash: d640a8d23aadf055a50215f0c0633f048f843d27ba5abcb0b2ebca046e1774f2
    /// tsc-span: _tsc.js:44210-44214
    fn check_strict_mode_with_statement(&mut self, node: NodeId) {
        self.error_on_first_token(
            node,
            &diagnostics::with_statements_are_not_allowed_in_strict_mode,
            &[],
        );
    }

    /// tsc-port: checkStrictModeLabeledStatement @6.0.3
    /// tsc-hash: 0d56574e1d9fbd4cb18d8c22773ef62cf041ca2c494bb67a8cc336b172e11de4
    /// tsc-span: _tsc.js:44215-44221
    ///
    /// tsgo reports a label on a declaration or variable statement in every
    /// file (binder/binder.go:1440-1446).
    fn check_strict_mode_labeled_statement(&mut self, node: NodeId) {
        let (label, statement) = match &self.source.arena.node(node).data() {
            NodeData::LabeledStatement(data) => (data.label, data.statement),
            _ => (None, None),
        };
        let Some(statement) = statement else { return };
        if is_declaration_statement_kind(kind_of(self.source, statement))
            || kind_of(self.source, statement) == SyntaxKind::VariableStatement
        {
            if let Some(label) = label {
                self.error_on_first_token(label, &diagnostics::A_label_is_not_allowed_here, &[]);
            }
        }
    }

    fn push_file_diagnostic(
        &mut self,
        start: usize,
        end: usize,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) {
        let args: Vec<JsString> = args
            .iter()
            .map(|arg| arg.diagnostic_value().to_owned())
            .collect();
        let to_utf16 = |byte: usize| -> u32 {
            self.source
                .positions()
                .byte_to_utf16(byte as u32)
                .expect("binder diagnostic offsets are UTF-8 scalar boundaries")
        };
        let start_utf16 = to_utf16(start);
        let end_utf16 = to_utf16(end);
        self.bind_diagnostics
            .push(tsc_diagnostics::Diagnostic::new_js(
                Some(self.source.file_name.clone()),
                Some(start_utf16),
                Some(end_utf16.saturating_sub(start_utf16)),
                tsc_diagnostics::MessageChain::new_js(message, &args),
            ));
    }

    // ---- the walk spine ----

    /// tsc bindEach (42834). Consumed by the stage-3.5 flow binders.
    fn bind_each(&mut self, nodes: Option<NodeArrayId>) {
        let Some(nodes) = nodes else { return };
        let count = self.source.arena.node_array(nodes).nodes.len();
        for index in 0..count {
            let node = self.source.arena.node_array(nodes).nodes[index];
            self.bind(Some(node));
        }
    }

    /// tsc-port: bindEachFunctionsFirst @6.0.3
    /// tsc-hash: 43522e842ac4d5d4a7b9d6e6a18bc582366d484bca16403e793fad540f52077d
    /// tsc-span: _tsc.js:42830-42833
    ///
    /// OBSERVABLE binding order: FunctionDeclarations bind before the
    /// other statements (hoisting), which shows up in declaration order
    /// and duplicate-diagnostic order.
    fn bind_each_functions_first(&mut self, nodes: Option<NodeArrayId>) {
        let Some(nodes) = nodes else { return };
        if self
            .source
            .arena
            .is_known_function_free_statement_list(nodes)
        {
            self.bind_each(Some(nodes));
            return;
        }
        let count = self.source.arena.node_array(nodes).nodes.len();
        for index in 0..count {
            let node = self.source.arena.node_array(nodes).nodes[index];
            if kind_of(self.source, node) == SyntaxKind::FunctionDeclaration {
                self.bind(Some(node));
            }
        }
        for index in 0..count {
            let node = self.source.arena.node_array(nodes).nodes[index];
            if kind_of(self.source, node) != SyntaxKind::FunctionDeclaration {
                self.bind(Some(node));
            } else {
                self.bind_reparsed_jsdoc_namespaces(node);
            }
        }
    }

    /// tsc bindEachChild (42840): every child in forEachChild order.
    fn bind_each_child(&mut self, node: NodeId) {
        for_each_child_mut(self, node, |binder, child| {
            binder.bind(Some(child));
            false
        });
    }

    #[inline(always)]
    fn bind_each_child_for_kind(&mut self, node: NodeId, kind: SyntaxKind) {
        tsc_syntax::for_each_child_mut_for_kind(self, node, kind, |binder, child| {
            binder.bind(Some(child));
            false
        });
    }

    /// tsc-port: bindChildren @6.0.3
    /// tsc-hash: 69e5dfbb76220dae84ed056c90a443fd58a7edfda6ac555da31683f2567d41c1
    /// tsc-span: _tsc.js:42843-42976
    ///
    #[inline(always)]
    pub(crate) fn bind_children(&mut self, node: NodeId, kind: SyntaxKind) {
        let save_in_assignment_pattern = self.in_assignment_pattern;
        self.in_assignment_pattern = false;
        // tsgo bindChildren (binder.go:1645-1660) sets Unreachable on an
        // unreachable potentially-executable node and never clears it: the
        // newly parsed source has no Unreachable flags.
        let current_flow = self.current_flow.expect("bindChildren runs under a flow");
        if current_flow == self.unreachable_flow {
            if can_have_flow_node(self.source, node) {
                self.node_flow.remove(&node);
            }
            if is_potentially_executable_node(self.source, node) {
                let flags = self.flags_of(node);
                self.set_flags_of(node, flags | NodeFlags::UNREACHABLE);
            }
            // A type alias tag binds its name and type only when the delayed
            // pass declares it in its host's container: tsgo reparses it into
            // a statement of that container (reparser.go:74-125), so a
            // typedef after a `return` does not declare its namespace in the
            // function.
            if matches!(
                kind,
                SyntaxKind::JSDocTypedefTag | SyntaxKind::JSDocCallbackTag
            ) {
                self.bind_jsdoc_type_alias(node);
            } else {
                self.bind_each_child_for_kind(node, kind);
            }
            self.bind_jsdoc(node);
            self.in_assignment_pattern = save_in_assignment_pattern;
            return;
        }
        if kind as u16 >= SyntaxKind::FirstStatement as u16
            && kind as u16 <= SyntaxKind::LastStatement as u16
            && can_have_flow_node(self.source, node)
        {
            self.node_flow.insert(node, current_flow);
        }
        match kind {
            SyntaxKind::WhileStatement => self.bind_while_statement(node),
            SyntaxKind::DoStatement => self.bind_do_statement(node),
            SyntaxKind::ForStatement => self.bind_for_statement(node),
            SyntaxKind::ForInStatement | SyntaxKind::ForOfStatement => {
                self.bind_for_in_or_for_of_statement(node)
            }
            SyntaxKind::IfStatement => self.bind_if_statement(node),
            SyntaxKind::ReturnStatement | SyntaxKind::ThrowStatement => {
                self.bind_return_or_throw(node)
            }
            SyntaxKind::BreakStatement | SyntaxKind::ContinueStatement => {
                self.bind_break_or_continue_statement(node)
            }
            SyntaxKind::TryStatement => self.bind_try_statement(node),
            SyntaxKind::SwitchStatement => self.bind_switch_statement(node),
            SyntaxKind::CaseBlock => self.bind_case_block(node),
            SyntaxKind::CaseClause => self.bind_case_clause(node),
            SyntaxKind::ExpressionStatement => self.bind_expression_statement(node),
            SyntaxKind::LabeledStatement => self.bind_labeled_statement(node),
            SyntaxKind::PrefixUnaryExpression => self.bind_prefix_unary_expression_flow(node),
            SyntaxKind::PostfixUnaryExpression => self.bind_postfix_unary_expression_flow(node),
            SyntaxKind::BinaryExpression => {
                if is_destructuring_assignment(self.source, node) {
                    self.in_assignment_pattern = save_in_assignment_pattern;
                    self.bind_destructuring_assignment_flow(node);
                    return;
                }
                self.bind_binary_expression_flow(node);
            }
            SyntaxKind::DeleteExpression => self.bind_delete_expression_flow(node),
            SyntaxKind::ConditionalExpression => self.bind_conditional_expression_flow(node),
            SyntaxKind::VariableDeclaration => self.bind_variable_declaration_flow(node),
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
                self.bind_access_expression_flow(node)
            }
            SyntaxKind::CallExpression => self.bind_call_expression_flow(node),
            SyntaxKind::NonNullExpression => self.bind_non_null_expression_flow(node),
            SyntaxKind::JSDocTypedefTag | SyntaxKind::JSDocCallbackTag => {
                self.bind_jsdoc_type_alias(node)
            }
            SyntaxKind::JSDocImportTag => self.bind_jsdoc_import_tag(node),
            SyntaxKind::SourceFile => {
                let (statements, end_of_file_token) = {
                    let binding_node = self.source.arena.node(node);
                    match binding_node.kind {
                        SyntaxKind::SourceFile => {
                            let data = binding_node
                                .as_source_file()
                                .expect("selected payload kind");
                            (data.statements, data.end_of_file_token)
                        }
                        _ => (None, None),
                    }
                };
                self.bind_each_functions_first(statements);
                self.bind(end_of_file_token);
            }
            SyntaxKind::Block | SyntaxKind::ModuleBlock => {
                self.bind_each_functions_first(statements_of(self.source, node));
            }
            SyntaxKind::BindingElement => self.bind_binding_element_flow(node),
            SyntaxKind::Parameter => self.bind_parameter_flow(node),
            SyntaxKind::ObjectLiteralExpression
            | SyntaxKind::ArrayLiteralExpression
            | SyntaxKind::PropertyAssignment
            | SyntaxKind::SpreadElement => {
                self.in_assignment_pattern = save_in_assignment_pattern;
                self.bind_each_child_for_kind(node, kind);
            }
            _ => {
                self.bind_each_child_for_kind(node, kind);
            }
        }
        self.bind_jsdoc(node);
        self.in_assignment_pattern = save_in_assignment_pattern;
    }

    /// tsc-port: bindJSDoc @6.0.3
    /// tsc-hash: ed742b2f32365942039700d838f0f74592cba3a51f5483245fed312bc89c8f08
    /// tsc-span: _tsc.js:44252-44267
    ///
    /// Parser finalization already owns the parent-only TS-file face.
    /// JS files bind attached documentation through its dedicated edge;
    /// ordinary for_each_child never sees this array. Inline, so a node of
    /// a TS file pays one branch, not a call.
    #[inline]
    fn bind_jsdoc(&mut self, host: NodeId) {
        if self.is_in_js_file() {
            self.bind_jsdoc_of_js_node(host);
        }
    }

    #[inline(never)]
    fn bind_jsdoc_of_js_node(&mut self, host: NodeId) {
        let Some(js_doc) = self.source.arena.node(host).js_doc() else {
            return;
        };
        let docs = self.source.arena.node_array(js_doc).nodes.to_vec();
        for doc in docs {
            self.bind(Some(doc));
        }
    }

    /// tsc-port: bindJSDocTypeAlias @6.0.3
    /// tsc-hash: 8cf0c3b0d331c78f424f350936ce80a41890652797352500ee64a594ffab0804
    /// tsc-span: _tsc.js:43715-43727
    fn bind_jsdoc_type_alias(&mut self, node: NodeId) {
        let (tag_name, comment) = match &self.source.arena.node(node).data() {
            NodeData::JSDocTypedefTag(data) => (
                data.tag_name,
                data.comment.as_ref().and_then(|comment| comment.nodes()),
            ),
            NodeData::JSDocCallbackTag(data) => (
                data.tag_name,
                data.comment.as_ref().and_then(|comment| comment.nodes()),
            ),
            _ => (None, None),
        };
        self.bind(tag_name);
        self.bind_each(comment);
    }

    /// tsc-port: bindJSDocImportTag @6.0.3
    /// tsc-hash: 0c6e051c6d4bf96725368bc57e64b1f1a9b69bd2e862337cce123d430bc91cca
    /// tsc-span: _tsc.js:43736-43743
    fn bind_jsdoc_import_tag(&mut self, node: NodeId) {
        let (tag_name, module_specifier, attributes, comment) =
            match &self.source.arena.node(node).data() {
                NodeData::JSDocImportTag(data) => (
                    data.tag_name,
                    data.module_specifier,
                    data.attributes,
                    data.comment.as_ref().and_then(|comment| comment.nodes()),
                ),
                _ => return,
            };
        self.bind(tag_name);
        self.bind(module_specifier);
        self.bind(attributes);
        self.bind_each(comment);
    }

    fn enclosing_container_from(&self, node: NodeId) -> Option<NodeId> {
        let mut current = parent_of(self.source, node);
        while let Some(candidate) = current {
            if get_container_flags(self.source, candidate).intersects(ContainerFlags::IS_CONTAINER)
            {
                return Some(candidate);
            }
            current = parent_of(self.source, candidate);
        }
        None
    }

    fn enclosing_block_scope_container_from(&self, node: NodeId) -> Option<NodeId> {
        let mut current = parent_of(self.source, node);
        while let Some(candidate) = current {
            if self.is_block_scope(candidate) {
                return Some(candidate);
            }
            current = parent_of(self.source, candidate);
        }
        None
    }

    fn is_block_scope(&self, node: NodeId) -> bool {
        match kind_of(self.source, node) {
            SyntaxKind::SourceFile
            | SyntaxKind::CaseBlock
            | SyntaxKind::CatchClause
            | SyntaxKind::ModuleDeclaration
            | SyntaxKind::ForStatement
            | SyntaxKind::ForInStatement
            | SyntaxKind::ForOfStatement
            | SyntaxKind::Constructor
            | SyntaxKind::MethodDeclaration
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
            | SyntaxKind::FunctionDeclaration
            | SyntaxKind::FunctionExpression
            | SyntaxKind::ArrowFunction
            | SyntaxKind::PropertyDeclaration
            | SyntaxKind::ClassStaticBlockDeclaration => true,
            SyntaxKind::Block => parent_of(self.source, node).is_none_or(|parent| {
                !is_function_like_kind(kind_of(self.source, parent))
                    && kind_of(self.source, parent) != SyntaxKind::ClassStaticBlockDeclaration
            }),
            _ => false,
        }
    }

    /// A `@typedef` / `@callback` with a type expression and a dotted name:
    /// tsgo reparses it into a namespace declaration (reparser.go:74-125,
    /// wrapInJSDocNamespace).
    fn is_reparsed_jsdoc_namespace(&self, tag: NodeId) -> bool {
        jsdoc_type_expression(self.source, tag).is_some()
            && jsdoc_full_name(self.source, tag)
                .is_some_and(|name| kind_of(self.source, name) != SyntaxKind::Identifier)
    }

    /// tsgo places the namespace declarations it reparses from a statement's
    /// dotted `@typedef` / `@callback` tags before the statement
    /// (parser.go:612-631) and binds them there, unlike the top-level type
    /// aliases it binds after the file (binder.go:1607-1616). Inline, so a
    /// node of a TS file pays one branch, not a call.
    #[inline]
    fn bind_reparsed_jsdoc_namespaces(&mut self, host: NodeId) {
        if self.is_in_js_file() {
            self.bind_reparsed_jsdoc_namespaces_of_js_node(host);
        }
    }

    #[inline(never)]
    fn bind_reparsed_jsdoc_namespaces_of_js_node(&mut self, host: NodeId) {
        let Some(js_doc) = self.source.arena.node(host).js_doc() else {
            return;
        };
        let in_statement_list = parent_of(self.source, host).is_some_and(|parent| {
            matches!(
                kind_of(self.source, parent),
                SyntaxKind::SourceFile
                    | SyntaxKind::Block
                    | SyntaxKind::ModuleBlock
                    | SyntaxKind::CaseClause
                    | SyntaxKind::DefaultClause
            )
        });
        if !in_statement_list {
            return;
        }
        let mut namespaces = Vec::new();
        for &doc in self.source.arena.node_array(js_doc).nodes {
            let NodeData::JSDoc(data) = &self.source.arena.node(doc).data() else {
                continue;
            };
            let Some(tags) = data.tags else {
                continue;
            };
            for &tag in self.source.arena.node_array(tags).nodes {
                if matches!(
                    kind_of(self.source, tag),
                    SyntaxKind::JSDocTypedefTag | SyntaxKind::JSDocCallbackTag
                ) && self.is_reparsed_jsdoc_namespace(tag)
                {
                    namespaces.push(tag);
                }
            }
        }
        for tag in namespaces {
            self.bind(jsdoc_type_expression(self.source, tag));
            self.bind(jsdoc_full_name(self.source, tag));
        }
    }

    /// tsgo (TypeScript 7.1) reparses a `@typedef` / `@callback` that has a
    /// type expression into a type alias statement before its host statement
    /// (reparser.go:74-125; parser.go:610-642 moves it out to the enclosing
    /// statement list) and binds it as a block-scoped declaration
    /// (binder.go:1246-1259; top-level JavaScript aliases after the file,
    /// 1607-1616). A dotted name declares nested namespaces. Without a type
    /// expression there is no alias, and neither a nameless typedef nor
    /// `@enum` anchors to the next declaration (tsc 6.0
    /// delayedBindJSDocTypedefTag).
    fn delayed_bind_jsdoc_typedef_tags(&mut self) {
        let aliases = std::mem::take(&mut self.delayed_type_aliases);
        if aliases.is_empty() {
            return;
        }
        let save_container = self.container;
        let save_last_container = self.last_container;
        let save_block_scope_container = self.block_scope_container;
        let save_current_flow = self.current_flow;
        for type_alias in aliases {
            let Some(type_expression) = jsdoc_type_expression(self.source, type_alias) else {
                continue;
            };
            let Some(host) =
                parent_of(self.source, type_alias).and_then(|doc| parent_of(self.source, doc))
            else {
                continue;
            };
            let host = jsdoc_statement_host(self.source, host);
            self.container = Some(
                self.enclosing_container_from(host)
                    .unwrap_or(self.source.root),
            );
            self.block_scope_container = Some(
                self.enclosing_block_scope_container_from(host)
                    .unwrap_or(self.source.root),
            );
            self.current_flow = Some(self.flow.create_flow_node(
                FlowFlags::START,
                crate::flow::FlowPayload::None,
                None,
            ));

            self.bind(Some(type_expression));
            match jsdoc_full_name(self.source, type_alias) {
                Some(full_name) if kind_of(self.source, full_name) != SyntaxKind::Identifier => {
                    self.bind(Some(full_name));
                }
                _ => self.bind_block_scoped_declaration(
                    type_alias,
                    SymbolFlags::TYPE_ALIAS,
                    SymbolFlags::TYPE_ALIAS_EXCLUDES,
                ),
            }
        }
        self.container = save_container;
        self.last_container = save_last_container;
        self.block_scope_container = save_block_scope_container;
        self.current_flow = save_current_flow;
    }

    /// tsc-port: bindJSDocImports @6.0.3
    /// tsc-hash: d375ec368ff9ff477272d321b5f92e7a84791bff6fe60a50f449fd9025229629
    /// tsc-span: _tsc.js:44073-44103
    fn bind_jsdoc_imports(&mut self) {
        let imports = std::mem::take(&mut self.js_doc_imports);
        if imports.is_empty() {
            return;
        }
        let save_container = self.container;
        let save_last_container = self.last_container;
        let save_block_scope_container = self.block_scope_container;
        let save_current_flow = self.current_flow;
        for import_tag in imports {
            let host = get_jsdoc_host(self.source, import_tag)
                .map(|host| jsdoc_statement_host(self.source, host));
            self.container = Some(
                host.and_then(|host| self.enclosing_container_from(host))
                    .unwrap_or(self.source.root),
            );
            self.block_scope_container = Some(
                host.and_then(|host| self.enclosing_block_scope_container_from(host))
                    .unwrap_or(self.source.root),
            );
            self.current_flow = Some(self.flow.create_flow_node(
                FlowFlags::START,
                crate::flow::FlowPayload::None,
                None,
            ));
            let import_clause = match &self.source.arena.node(import_tag).data() {
                NodeData::JSDocImportTag(data) => data.import_clause,
                _ => None,
            };
            self.bind(import_clause);
        }
        self.container = save_container;
        self.last_container = save_last_container;
        self.block_scope_container = save_block_scope_container;
        self.current_flow = save_current_flow;
    }

    // ---- stage 3.5: the flow-aware statement binders ----

    fn current_flow_id(&self) -> FlowId {
        self.current_flow.expect("flow binder runs under a flow")
    }

    /// tsc doWithConditionalBranches (43184).
    fn do_with_conditional_branches<F>(
        &mut self,
        action: F,
        value: Option<NodeId>,
        true_target: FlowId,
        false_target: FlowId,
    ) where
        F: FnOnce(&mut Self, Option<NodeId>),
    {
        let saved_true_target = self.current_true_target;
        let saved_false_target = self.current_false_target;
        self.current_true_target = Some(true_target);
        self.current_false_target = Some(false_target);
        action(self, value);
        self.current_true_target = saved_true_target;
        self.current_false_target = saved_false_target;
    }

    /// tsc-port: bindCondition @6.0.3
    /// tsc-hash: 38b592763838cdc8d6c70e67e0ad00e3a3ddd511ee49454ded711ee5a7cc7cfd
    /// tsc-span: _tsc.js:43193-43199
    fn bind_condition(&mut self, node: Option<NodeId>, true_target: FlowId, false_target: FlowId) {
        self.do_with_conditional_branches(
            |binder, value| binder.bind(value),
            node,
            true_target,
            false_target,
        );
        let logical_like = node.is_some_and(|node| {
            crate::node_util::is_logical_or_coalescing_assignment_expression(self.source, node)
                || is_logical_expression(self.source, node)
                || crate::node_util::is_optional_chain(self.source, node)
                    && crate::node_util::is_outermost_optional_chain(self.source, node)
        });
        if !logical_like {
            let current = self.current_flow_id();
            let true_condition =
                self.create_flow_condition(FlowFlags::TRUE_CONDITION, current, node);
            self.flow.add_antecedent(true_target, true_condition);
            let false_condition =
                self.create_flow_condition(FlowFlags::FALSE_CONDITION, current, node);
            self.flow.add_antecedent(false_target, false_condition);
        }
    }

    /// tsc bindIterativeStatement (43200).
    fn bind_iterative_statement(
        &mut self,
        node: Option<NodeId>,
        break_target: FlowId,
        continue_target: FlowId,
    ) {
        let save_break_target = self.current_break_target;
        let save_continue_target = self.current_continue_target;
        self.current_break_target = Some(break_target);
        self.current_continue_target = Some(continue_target);
        self.bind(node);
        self.current_break_target = save_break_target;
        self.current_continue_target = save_continue_target;
    }

    /// tsc-port: setContinueTarget @6.0.3
    /// tsc-hash: 5cf6caaae1c8407e3697dc739875bf7245ffe23e5cce3f0488bd3d544f93b1d3
    /// tsc-span: _tsc.js:43209-43217
    fn set_continue_target(&mut self, mut node: NodeId, target: FlowId) -> FlowId {
        let mut label_index = self.active_label_list.len();
        while label_index > 0
            && parent_of(self.source, node)
                .is_some_and(|parent| kind_of(self.source, parent) == SyntaxKind::LabeledStatement)
        {
            label_index -= 1;
            self.active_label_list[label_index].continue_target = Some(target);
            node = parent_of(self.source, node).unwrap();
        }
        target
    }

    /// tsc-port: bindWhileStatement @6.0.3
    /// tsc-hash: 9502783d5fee9d39b7c22c38d0c2168ce81a14afdefe39bbc301bacde7070863
    /// tsc-span: _tsc.js:43218-43229
    fn bind_while_statement(&mut self, node: NodeId) {
        let (expression, statement) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::WhileStatement => {
                    let data = binding_node
                        .as_while_statement()
                        .expect("selected payload kind");
                    (data.expression, data.statement)
                }
                _ => (None, None),
            }
        };
        let loop_label = self.flow.create_loop_label();
        let pre_while_label = self.set_continue_target(node, loop_label);
        let pre_body_label = self.flow.create_branch_label();
        let post_while_label = self.flow.create_branch_label();
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_while_label, current);
        self.current_flow = Some(pre_while_label);
        self.bind_condition(expression, pre_body_label, post_while_label);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(pre_body_label, self.unreachable_flow),
        );
        self.bind_iterative_statement(statement, post_while_label, pre_while_label);
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_while_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(post_while_label, self.unreachable_flow),
        );
    }

    /// tsc-port: bindDoStatement @6.0.3
    /// tsc-hash: 70fbd4032fe8fe8209fbc80b5f0ba0b5baeac97dfb6d2b600268edf78ea42512
    /// tsc-span: _tsc.js:43230-43241
    fn bind_do_statement(&mut self, node: NodeId) {
        let (expression, statement) = match &self.source.arena.node(node).data() {
            NodeData::DoStatement(data) => (data.expression, data.statement),
            _ => (None, None),
        };
        let pre_do_label = self.flow.create_loop_label();
        let branch = self.flow.create_branch_label();
        let pre_condition_label = self.set_continue_target(node, branch);
        let post_do_label = self.flow.create_branch_label();
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_do_label, current);
        self.current_flow = Some(pre_do_label);
        self.bind_iterative_statement(statement, post_do_label, pre_condition_label);
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_condition_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(pre_condition_label, self.unreachable_flow),
        );
        self.bind_condition(expression, pre_do_label, post_do_label);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(post_do_label, self.unreachable_flow),
        );
    }

    /// tsc-port: bindForStatement @6.0.3
    /// tsc-hash: 33154d21bb57ca621342024056e1f05dc01206e8e3ab4d0986a83536c292fd12
    /// tsc-span: _tsc.js:43242-43258
    fn bind_for_statement(&mut self, node: NodeId) {
        let (initializer, condition, incrementor, statement) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::ForStatement => {
                    let data = binding_node
                        .as_for_statement()
                        .expect("selected payload kind");
                    (
                        data.initializer,
                        data.condition,
                        data.incrementor,
                        data.statement,
                    )
                }
                _ => (None, None, None, None),
            }
        };
        self.bind(initializer);
        // tsgo (binder.go:1888-1899): an initializer that ends the flow (a
        // throwing IIFE) leaves the loop unreachable. Building the loop would
        // drop the unreachable entry and leave a cycle with no exit.
        if self.current_flow_id() == self.unreachable_flow {
            self.bind(condition);
            self.bind(statement);
            self.bind(incrementor);
            return;
        }
        let loop_label = self.flow.create_loop_label();
        let pre_loop_label = self.set_continue_target(node, loop_label);
        let pre_body_label = self.flow.create_branch_label();
        let pre_incrementor_label = self.flow.create_branch_label();
        let post_loop_label = self.flow.create_branch_label();
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_loop_label, current);
        self.current_flow = Some(pre_loop_label);
        self.bind_condition(condition, pre_body_label, post_loop_label);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(pre_body_label, self.unreachable_flow),
        );
        self.bind_iterative_statement(statement, post_loop_label, pre_incrementor_label);
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_incrementor_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(pre_incrementor_label, self.unreachable_flow),
        );
        self.bind(incrementor);
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_loop_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(post_loop_label, self.unreachable_flow),
        );
    }

    /// tsc-port: bindForInOrForOfStatement @6.0.3
    /// tsc-hash: cc766c2bf078174e8f5786cc99b1e4a742df64fa97bb78ee482a76a969b7a683
    /// tsc-span: _tsc.js:43259-43276
    fn bind_for_in_or_for_of_statement(&mut self, node: NodeId) {
        let (expression, initializer, statement, await_modifier) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::ForInStatement => {
                    let data = binding_node
                        .as_for_in_statement()
                        .expect("selected payload kind");

                    (data.expression, data.initializer, data.statement, None)
                }
                SyntaxKind::ForOfStatement => {
                    let data = binding_node
                        .as_for_of_statement()
                        .expect("selected payload kind");
                    (
                        data.expression,
                        data.initializer,
                        data.statement,
                        data.await_modifier,
                    )
                }
                _ => (None, None, None, None),
            }
        };
        self.bind(expression);
        // tsgo (binder.go:1918-1928): like the for-loop initializer.
        if self.current_flow_id() == self.unreachable_flow {
            self.bind(initializer);
            self.bind(statement);
            return;
        }
        let loop_label = self.flow.create_loop_label();
        let pre_loop_label = self.set_continue_target(node, loop_label);
        let post_loop_label = self.flow.create_branch_label();
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_loop_label, current);
        self.current_flow = Some(pre_loop_label);
        if kind_of(self.source, node) == SyntaxKind::ForOfStatement {
            self.bind(await_modifier);
        }
        let current = self.current_flow_id();
        self.flow.add_antecedent(post_loop_label, current);
        self.bind(initializer);
        if let Some(initializer) = initializer {
            if kind_of(self.source, initializer) != SyntaxKind::VariableDeclarationList {
                self.bind_assignment_target_flow(initializer);
            }
        }
        self.bind_iterative_statement(statement, post_loop_label, pre_loop_label);
        let current = self.current_flow_id();
        self.flow.add_antecedent(pre_loop_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(post_loop_label, self.unreachable_flow),
        );
    }

    /// tsc-port: bindIfStatement @6.0.3
    /// tsc-hash: 2c30dad48c8cea8fc38dcf71dc1540246ea176334ec080e5b11f00bb2506dcf7
    /// tsc-span: _tsc.js:43277-43289
    fn bind_if_statement(&mut self, node: NodeId) {
        let (expression, then_statement, else_statement) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::IfStatement => {
                    let data = binding_node
                        .as_if_statement()
                        .expect("selected payload kind");

                    (data.expression, data.then_statement, data.else_statement)
                }
                _ => (None, None, None),
            }
        };
        let then_label = self.flow.create_branch_label();
        let else_label = self.flow.create_branch_label();
        let post_if_label = self.flow.create_branch_label();
        self.bind_condition(expression, then_label, else_label);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(then_label, self.unreachable_flow),
        );
        self.bind(then_statement);
        let current = self.current_flow_id();
        self.flow.add_antecedent(post_if_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(else_label, self.unreachable_flow),
        );
        self.bind(else_statement);
        let current = self.current_flow_id();
        self.flow.add_antecedent(post_if_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(post_if_label, self.unreachable_flow),
        );
    }

    /// tsc-port: bindReturnOrThrow @6.0.3
    /// tsc-hash: 0d74669036bab103742a58d7497ed102c16393074edc7a911ca0a5e86369327d
    /// tsc-span: _tsc.js:43290-43303
    fn bind_return_or_throw(&mut self, node: NodeId) {
        let expression = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::ReturnStatement => {
                    let data = binding_node
                        .as_return_statement()
                        .expect("selected payload kind");
                    data.expression
                }
                SyntaxKind::ThrowStatement => {
                    let data = binding_node
                        .as_throw_statement()
                        .expect("selected payload kind");
                    data.expression
                }
                _ => None,
            }
        };
        let saved_in_return_position = self.in_return_position;
        self.in_return_position = true;
        self.bind(expression);
        self.in_return_position = saved_in_return_position;
        if kind_of(self.source, node) == SyntaxKind::ReturnStatement {
            self.has_explicit_return = true;
            if let Some(return_target) = self.current_return_target {
                let current = self.current_flow_id();
                self.flow.add_antecedent(return_target, current);
            }
        }
        self.current_flow = Some(self.unreachable_flow);
        self.has_flow_effects = true;
    }

    /// tsc-port: bindBreakOrContinueStatement @6.0.3
    /// tsc-hash: e28e187b38fa438f170acb5ab7ffcd119b5c320398e7f55783d452e1e075363c
    /// tsc-span: _tsc.js:43320-43331
    fn bind_break_or_continue_statement(&mut self, node: NodeId) {
        let label = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::BreakStatement => {
                    let data = binding_node
                        .as_break_statement()
                        .expect("selected payload kind");
                    data.label
                }
                SyntaxKind::ContinueStatement => {
                    let data = binding_node
                        .as_continue_statement()
                        .expect("selected payload kind");
                    data.label
                }
                _ => None,
            }
        };
        self.bind(label);
        match label {
            Some(label) => {
                let escaped = {
                    let binding_node = self.source.arena.node(label);
                    match binding_node.kind {
                        SyntaxKind::Identifier => {
                            let data = binding_node.as_identifier().expect("selected payload kind");
                            data.escaped_text
                        }
                        _ => return,
                    }
                };
                // tsc findActiveLabel (43304): innermost first.
                if let Some(index) = self
                    .active_label_list
                    .iter()
                    .rposition(|active| active.name == escaped)
                {
                    self.active_label_list[index].referenced = true;
                    let break_target = self.active_label_list[index].break_target;
                    let continue_target = self.active_label_list[index].continue_target;
                    self.bind_break_or_continue_flow(node, Some(break_target), continue_target);
                }
            }
            None => {
                self.bind_break_or_continue_flow(
                    node,
                    self.current_break_target,
                    self.current_continue_target,
                );
            }
        }
    }

    /// tsc-port: bindBreakOrContinueFlow @6.0.3
    /// tsc-hash: 99fe8f25f7a54117a93de4d3fda393524e8d08aedcc434245101e96facbbb0c3
    /// tsc-span: _tsc.js:43312-43319
    fn bind_break_or_continue_flow(
        &mut self,
        node: NodeId,
        break_target: Option<FlowId>,
        continue_target: Option<FlowId>,
    ) {
        let flow_label = if kind_of(self.source, node) == SyntaxKind::BreakStatement {
            break_target
        } else {
            continue_target
        };
        if let Some(flow_label) = flow_label {
            let current = self.current_flow_id();
            self.flow.add_antecedent(flow_label, current);
            self.current_flow = Some(self.unreachable_flow);
            self.has_flow_effects = true;
        }
    }

    /// tsc-port: bindTryStatement @6.0.3
    /// tsc-hash: 27e30684473d6f50b0b0522497a94c9e39bb2ff8f908d3fb43110f7dda8bfd67
    /// tsc-span: _tsc.js:43332-43374
    fn bind_try_statement(&mut self, node: NodeId) {
        let (try_block, catch_clause, finally_block) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::TryStatement => {
                    let data = binding_node
                        .as_try_statement()
                        .expect("selected payload kind");
                    (data.try_block, data.catch_clause, data.finally_block)
                }
                _ => (None, None, None),
            }
        };
        let save_return_target = self.current_return_target;
        let save_exception_target = self.current_exception_target;
        let normal_exit_label = self.flow.create_branch_label();
        let return_label = self.flow.create_branch_label();
        let mut exception_label = self.flow.create_branch_label();
        if finally_block.is_some() {
            self.current_return_target = Some(return_label);
        }
        let current = self.current_flow_id();
        self.flow.add_antecedent(exception_label, current);
        self.current_exception_target = Some(exception_label);
        self.bind(try_block);
        let current = self.current_flow_id();
        self.flow.add_antecedent(normal_exit_label, current);
        if catch_clause.is_some() {
            self.current_flow = Some(
                self.flow
                    .finish_flow_label(exception_label, self.unreachable_flow),
            );
            exception_label = self.flow.create_branch_label();
            let current = self.current_flow_id();
            self.flow.add_antecedent(exception_label, current);
            self.current_exception_target = Some(exception_label);
            self.bind(catch_clause);
            let current = self.current_flow_id();
            self.flow.add_antecedent(normal_exit_label, current);
        }
        self.current_return_target = save_return_target;
        self.current_exception_target = save_exception_target;
        if finally_block.is_some() {
            let finally_label = self.flow.create_branch_label();
            let mut antecedents = self.flow.label_items(normal_exit_label);
            antecedents.extend(self.flow.label_items(exception_label));
            antecedents.extend(self.flow.label_items(return_label));
            self.flow.set_label_antecedents(finally_label, antecedents);
            self.current_flow = Some(finally_label);
            self.bind(finally_block);
            let current = self.current_flow_id();
            if self
                .flow
                .flow(current)
                .flags
                .intersects(FlowFlags::UNREACHABLE)
            {
                self.current_flow = Some(self.unreachable_flow);
            } else {
                if let Some(return_target) = self.current_return_target {
                    let return_antecedents = self.flow.label_items(return_label);
                    if !return_antecedents.is_empty() {
                        let reduce = self.flow.create_reduce_label(
                            finally_label,
                            return_antecedents,
                            current,
                        );
                        self.flow.add_antecedent(return_target, reduce);
                    }
                }
                if let Some(exception_target) = self.current_exception_target {
                    let exception_antecedents = self.flow.label_items(exception_label);
                    if !exception_antecedents.is_empty() {
                        let reduce = self.flow.create_reduce_label(
                            finally_label,
                            exception_antecedents,
                            current,
                        );
                        self.flow.add_antecedent(exception_target, reduce);
                    }
                }
                let normal_antecedents = self.flow.label_items(normal_exit_label);
                self.current_flow = Some(if normal_antecedents.is_empty() {
                    self.unreachable_flow
                } else {
                    self.flow
                        .create_reduce_label(finally_label, normal_antecedents, current)
                });
            }
        } else {
            self.current_flow = Some(
                self.flow
                    .finish_flow_label(normal_exit_label, self.unreachable_flow),
            );
        }
    }

    /// tsc-port: bindSwitchStatement @6.0.3
    /// tsc-hash: 92b2f46ea4a5ce9af156abe3d6a00b47a3059978d1217d24aedf349581f24c9f
    /// tsc-span: _tsc.js:43375-43392
    fn bind_switch_statement(&mut self, node: NodeId) {
        let (expression, case_block) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::SwitchStatement => {
                    let data = binding_node
                        .as_switch_statement()
                        .expect("selected payload kind");
                    (data.expression, data.case_block)
                }
                _ => (None, None),
            }
        };
        let post_switch_label = self.flow.create_branch_label();
        self.bind(expression);
        let save_break_target = self.current_break_target;
        let save_pre_switch_case_flow = self.pre_switch_case_flow;
        self.current_break_target = Some(post_switch_label);
        self.pre_switch_case_flow = self.current_flow;
        self.bind(case_block);
        let current = self.current_flow_id();
        self.flow.add_antecedent(post_switch_label, current);
        let has_default = case_block.is_some_and(|case_block| {
            let binding_node = self.source.arena.node(case_block);
            match binding_node.kind {
                SyntaxKind::CaseBlock => {
                    let data = binding_node.as_case_block().expect("selected payload kind");
                    data.clauses.is_some_and(|clauses| {
                        self.source
                            .arena
                            .node_array(clauses)
                            .nodes
                            .iter()
                            .any(|&clause| {
                                kind_of(self.source, clause) == SyntaxKind::DefaultClause
                            })
                    })
                }
                _ => false,
            }
        });
        self.possibly_exhaustive.insert(
            node,
            !has_default && self.flow.label_is_empty(post_switch_label),
        );
        if !has_default {
            let pre = self.pre_switch_case_flow.expect("switch flow");
            let clause = self.create_flow_switch_clause(pre, node, 0, 0);
            self.flow.add_antecedent(post_switch_label, clause);
        }
        self.current_break_target = save_break_target;
        self.pre_switch_case_flow = save_pre_switch_case_flow;
        self.current_flow = Some(
            self.flow
                .finish_flow_label(post_switch_label, self.unreachable_flow),
        );
    }

    /// tsc-port: bindCaseBlock @6.0.3
    /// tsc-hash: bd1cf1fbddf3aeec7e66acf5515b3ca553645c4e477d4e96664c6d0194e7efeb
    /// tsc-span: _tsc.js:43393-43417
    fn bind_case_block(&mut self, node: NodeId) {
        let clauses = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::CaseBlock => {
                    let data = binding_node.as_case_block().expect("selected payload kind");
                    data.clauses
                }
                _ => None,
            }
        };
        let Some(clauses) = clauses else { return };
        let clauses = self.source.arena.node_array(clauses).nodes.to_vec();
        let switch_statement = parent_of(self.source, node).expect("case block parent");
        let switch_expression = {
            let binding_node = self.source.arena.node(switch_statement);
            match binding_node.kind {
                SyntaxKind::SwitchStatement => {
                    let data = binding_node
                        .as_switch_statement()
                        .expect("selected payload kind");
                    data.expression
                }
                _ => None,
            }
        };
        let is_narrowing_switch = switch_expression.is_some_and(|expression| {
            kind_of(self.source, expression) == SyntaxKind::TrueKeyword
                || is_narrowing_expression(self.source, expression)
        });
        let mut fallthrough_flow = self.unreachable_flow;
        let mut i = 0usize;
        while i < clauses.len() {
            let clause_start = i;
            while clause_statements_empty(self.source, clauses[i]) && i + 1 < clauses.len() {
                if fallthrough_flow == self.unreachable_flow {
                    self.current_flow = self.pre_switch_case_flow;
                }
                self.bind(Some(clauses[i]));
                i += 1;
            }
            let pre_case_label = self.flow.create_branch_label();
            let antecedent = if is_narrowing_switch {
                let pre = self.pre_switch_case_flow.expect("switch flow");
                self.create_flow_switch_clause(
                    pre,
                    switch_statement,
                    clause_start as u32,
                    (i + 1) as u32,
                )
            } else {
                self.pre_switch_case_flow.expect("switch flow")
            };
            self.flow.add_antecedent(pre_case_label, antecedent);
            self.flow.add_antecedent(pre_case_label, fallthrough_flow);
            self.current_flow = Some(
                self.flow
                    .finish_flow_label(pre_case_label, self.unreachable_flow),
            );
            let clause = clauses[i];
            self.bind(Some(clause));
            fallthrough_flow = self.current_flow_id();
            let current = self.current_flow_id();
            if !self
                .flow
                .flow(current)
                .flags
                .intersects(FlowFlags::UNREACHABLE)
                && i != clauses.len() - 1
            {
                self.node_fallthrough_flow.insert(clause, current);
            }
            i += 1;
        }
    }

    /// tsc-port: bindCaseClause @6.0.3
    /// tsc-hash: babfa2aba74aff33e0f550fb1b59d6a3a52472b8412209bc37561c01b7507076
    /// tsc-span: _tsc.js:43418-43424
    fn bind_case_clause(&mut self, node: NodeId) {
        let (expression, statements) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::CaseClause => {
                    let data = binding_node
                        .as_case_clause()
                        .expect("selected payload kind");
                    (data.expression, data.statements)
                }
                _ => (None, None),
            }
        };
        let save_current_flow = self.current_flow;
        self.current_flow = self.pre_switch_case_flow;
        self.bind(expression);
        self.current_flow = save_current_flow;
        self.bind_each(statements);
    }

    /// tsc-port: bindExpressionStatement @6.0.3
    /// tsc-hash: ecc460eac354017bf8eb09bd872917b739db3a55c1047174100aa7212b22818e
    /// tsc-span: _tsc.js:43425-43428
    fn bind_expression_statement(&mut self, node: NodeId) {
        let expression = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::ExpressionStatement => {
                    let data = binding_node
                        .as_expression_statement()
                        .expect("selected payload kind");
                    data.expression
                }
                _ => None,
            }
        };
        self.bind(expression);
        if let Some(expression) = expression {
            self.maybe_bind_expression_flow_if_call(expression);
        }
    }

    /// tsc-port: maybeBindExpressionFlowIfCall @6.0.3
    /// tsc-hash: e63aedaf525ec80be365b3176f72d498a0186fa44337f126ef781ac3ea3fec05
    /// tsc-span: _tsc.js:43429-43436
    fn maybe_bind_expression_flow_if_call(&mut self, node: NodeId) {
        if let Some(data) = self.source.arena.node(node).as_call_expression() {
            if let Some(expression) = data.expression {
                if kind_of(self.source, expression) != SyntaxKind::SuperKeyword
                    && crate::node_util::is_dotted_name(self.source, expression)
                {
                    let current = self.current_flow_id();
                    self.current_flow = Some(self.create_flow_call(current, node));
                }
            }
        }
    }

    /// tsc-port: bindLabeledStatement @6.0.3
    /// tsc-hash: c1caa33a967160b6944fdc88e26a45551b32980a05b7acf5b14eb2246851c828
    /// tsc-span: _tsc.js:43437-43454
    fn bind_labeled_statement(&mut self, node: NodeId) {
        let (label, statement) = match &self.source.arena.node(node).data() {
            NodeData::LabeledStatement(data) => (data.label, data.statement),
            _ => (None, None),
        };
        let post_statement_label = self.flow.create_branch_label();
        let name = label
            .and_then(|label| match &self.source.arena.node(label).data() {
                // Labels are grammar identifiers, never literal property values.
                NodeData::Identifier(data) => Some(data.escaped_text),
                _ => None,
            })
            .unwrap_or_default();
        self.active_label_list.push(crate::flow::ActiveLabel {
            name,
            break_target: post_statement_label,
            continue_target: None,
            referenced: false,
        });
        self.bind(label);
        self.bind(statement);
        let active = self.active_label_list.pop().expect("active label");
        if !active.referenced {
            if let Some(label) = label {
                let flags = self.flags_of(label);
                self.set_flags_of(label, flags | NodeFlags::UNREACHABLE);
            }
        }
        let current = self.current_flow_id();
        self.flow.add_antecedent(post_statement_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(post_statement_label, self.unreachable_flow),
        );
    }

    /// tsc-port: bindDestructuringTargetFlow @6.0.3
    /// tsc-hash: 4bbc1240b69e059e2e26beb081750843d9b27e52a8b7b5f7d6e97ae44f56b834
    /// tsc-span: _tsc.js:43455-43461
    fn bind_destructuring_target_flow(&mut self, node: NodeId) {
        let assignment_left = match &self.source.arena.node(node).data() {
            NodeData::BinaryExpression(data)
                if data.operator_token.is_some_and(|token| {
                    kind_of(self.source, token) == SyntaxKind::EqualsToken
                }) =>
            {
                data.left
            }
            _ => None,
        };
        match assignment_left {
            Some(left) => self.bind_assignment_target_flow(left),
            None => self.bind_assignment_target_flow(node),
        }
    }

    /// tsc-port: bindAssignmentTargetFlow @6.0.3
    /// tsc-hash: e2bc7e620c720971a769b61333e5bc975415031d9d0bc18c8adabbae1ba24b7d
    /// tsc-span: _tsc.js:43462-43484
    fn bind_assignment_target_flow(&mut self, node: NodeId) {
        if is_narrowable_reference(self.source, node) {
            let current = self.current_flow_id();
            self.current_flow =
                Some(self.create_flow_mutation(FlowFlags::ASSIGNMENT, current, node));
        } else if kind_of(self.source, node) == SyntaxKind::ArrayLiteralExpression {
            let elements = match &self.source.arena.node(node).data() {
                NodeData::ArrayLiteralExpression(data) => data.elements,
                _ => None,
            };
            let Some(elements) = elements else { return };
            for &element in &self.source.arena.node_array(elements).nodes.to_vec() {
                if kind_of(self.source, element) == SyntaxKind::SpreadElement {
                    if let Some(expression) = crate::node_util::expression_of(self.source, element)
                    {
                        self.bind_assignment_target_flow(expression);
                    }
                } else {
                    self.bind_destructuring_target_flow(element);
                }
            }
        } else if kind_of(self.source, node) == SyntaxKind::ObjectLiteralExpression {
            let properties = match &self.source.arena.node(node).data() {
                NodeData::ObjectLiteralExpression(data) => data.properties,
                _ => None,
            };
            let Some(properties) = properties else { return };
            for &property in &self.source.arena.node_array(properties).nodes.to_vec() {
                match &self.source.arena.node(property).data() {
                    NodeData::PropertyAssignment(data) => {
                        if let Some(initializer) = data.initializer {
                            self.bind_destructuring_target_flow(initializer);
                        }
                    }
                    NodeData::ShorthandPropertyAssignment(data) => {
                        if let Some(name) = data.name {
                            self.bind_assignment_target_flow(name);
                        }
                    }
                    NodeData::SpreadAssignment(data) => {
                        if let Some(expression) = data.expression {
                            self.bind_assignment_target_flow(expression);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// tsc-port: bindLogicalLikeExpression @6.0.3
    /// tsc-hash: 17687f6038c4afe0a3f4cc4635f82ecd6d567a6ec83cdc780f76f2052de7f8dd
    /// tsc-span: _tsc.js:43485-43502
    fn bind_logical_like_expression(
        &mut self,
        node: NodeId,
        true_target: FlowId,
        false_target: FlowId,
    ) {
        let (left, operator_token, right) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::BinaryExpression => {
                    let data = binding_node
                        .as_binary_expression()
                        .expect("selected payload kind");
                    (data.left, data.operator_token, data.right)
                }
                _ => (None, None, None),
            }
        };
        let operator = operator_token
            .map(|token| kind_of(self.source, token))
            .unwrap_or(SyntaxKind::Unknown);
        let pre_right_label = self.flow.create_branch_label();
        if matches!(
            operator,
            SyntaxKind::AmpersandAmpersandToken | SyntaxKind::AmpersandAmpersandEqualsToken
        ) {
            self.bind_condition(left, pre_right_label, false_target);
        } else {
            self.bind_condition(left, true_target, pre_right_label);
        }
        self.current_flow = Some(
            self.flow
                .finish_flow_label(pre_right_label, self.unreachable_flow),
        );
        self.bind(operator_token);
        if crate::node_util::is_logical_or_coalescing_assignment_operator(operator) {
            self.do_with_conditional_branches(
                |binder, value| binder.bind(value),
                right,
                true_target,
                false_target,
            );
            if let Some(left) = left {
                self.bind_assignment_target_flow(left);
            }
            let current = self.current_flow_id();
            let true_condition =
                self.create_flow_condition(FlowFlags::TRUE_CONDITION, current, Some(node));
            self.flow.add_antecedent(true_target, true_condition);
            let false_condition =
                self.create_flow_condition(FlowFlags::FALSE_CONDITION, current, Some(node));
            self.flow.add_antecedent(false_target, false_condition);
        } else {
            self.bind_condition(right, true_target, false_target);
        }
    }

    /// tsc-port: bindPrefixUnaryExpressionFlow @6.0.3
    /// tsc-hash: 10090c29ecfd2fc2ceab949352b6390644f5f511de68bdcffca952227ea231df
    /// tsc-span: _tsc.js:43503-43517
    fn bind_prefix_unary_expression_flow(&mut self, node: NodeId) {
        let (operator, operand) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::PrefixUnaryExpression => {
                    let data = binding_node
                        .as_prefix_unary_expression()
                        .expect("selected payload kind");
                    (data.operator, data.operand)
                }
                _ => (SyntaxKind::Unknown, None),
            }
        };
        if operator == SyntaxKind::ExclamationToken {
            let save_true_target = self.current_true_target;
            std::mem::swap(
                &mut self.current_true_target,
                &mut self.current_false_target,
            );
            self.bind_each_child(node);
            self.current_false_target = self.current_true_target;
            self.current_true_target = save_true_target;
        } else {
            self.bind_each_child(node);
            if matches!(
                operator,
                SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
            ) {
                if let Some(operand) = operand {
                    self.bind_assignment_target_flow(operand);
                }
            }
        }
    }

    /// tsc-port: bindPostfixUnaryExpressionFlow @6.0.3
    /// tsc-hash: 15652bcbf955f7a2cf0a4f04eb33326f8f1cb5501e70edb9be966ab11578f25a
    /// tsc-span: _tsc.js:43518-43523
    fn bind_postfix_unary_expression_flow(&mut self, node: NodeId) {
        let (operator, operand) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::PostfixUnaryExpression => {
                    let data = binding_node
                        .as_postfix_unary_expression()
                        .expect("selected payload kind");
                    (data.operator, data.operand)
                }
                _ => (SyntaxKind::Unknown, None),
            }
        };
        self.bind_each_child(node);
        if matches!(
            operator,
            SyntaxKind::PlusPlusToken | SyntaxKind::MinusMinusToken
        ) {
            if let Some(operand) = operand {
                self.bind_assignment_target_flow(operand);
            }
        }
    }

    /// tsc-port: bindDestructuringAssignmentFlow @6.0.3
    /// tsc-hash: e9031917fa13ae8fa0b0b28ea8904624e1a167012673309191025b1f5173809b
    /// tsc-span: _tsc.js:43524-43539
    fn bind_destructuring_assignment_flow(&mut self, node: NodeId) {
        let (left, operator_token, right) = match &self.source.arena.node(node).data() {
            NodeData::BinaryExpression(data) => (data.left, data.operator_token, data.right),
            _ => (None, None, None),
        };
        if self.in_assignment_pattern {
            self.in_assignment_pattern = false;
            self.bind(operator_token);
            self.bind(right);
            self.in_assignment_pattern = true;
            self.bind(left);
        } else {
            self.in_assignment_pattern = true;
            self.bind(left);
            self.in_assignment_pattern = false;
            self.bind(operator_token);
            self.bind(right);
        }
        if let Some(left) = left {
            self.bind_assignment_target_flow(left);
        }
    }

    /// tsc-port: createBindBinaryExpressionFlow @6.0.3
    /// tsc-hash: e217a0674ed7e6f9c345973be05caca095c1eac5ed6c0b2640667767fc233787
    /// tsc-span: _tsc.js:43540-43639
    ///
    /// NON-RECURSIVE work-stack state machine (deep binary chains in
    /// the corpus overflow a recursive binder).
    fn bind_binary_expression_flow(&mut self, root: NodeId) {
        #[derive(Clone, Copy)]
        enum Stage {
            Enter,
            Left,
            Operator,
            Right,
            Exit,
        }
        struct Frame {
            node: NodeId,
            stage: Stage,
            skip: bool,
        }
        let mut stack = vec![Frame {
            node: root,
            stage: Stage::Enter,
            skip: false,
        }];
        while let Some(top) = stack.len().checked_sub(1) {
            let node = stack[top].node;
            let (left, operator_token, right) = {
                let binding_node = self.source.arena.node(node);
                match binding_node.kind {
                    SyntaxKind::BinaryExpression => {
                        let data = binding_node
                            .as_binary_expression()
                            .expect("selected payload kind");
                        (data.left, data.operator_token, data.right)
                    }
                    _ => (None, None, None),
                }
            };
            let operator = operator_token
                .map(|token| kind_of(self.source, token))
                .unwrap_or(SyntaxKind::Unknown);
            match stack[top].stage {
                Stage::Enter => {
                    // Non-root frames re-run bindWorker (the trampoline's
                    // onEnter).
                    if top > 0 {
                        self.bind_worker(node, SyntaxKind::BinaryExpression);
                    }
                    if crate::node_util::is_logical_or_coalescing_binary_operator(operator)
                        || crate::node_util::is_logical_or_coalescing_assignment_operator(operator)
                    {
                        if is_top_level_logical_expression(self.source, node) {
                            let post_expression_label = self.flow.create_branch_label();
                            let save_current_flow = self.current_flow;
                            let save_has_flow_effects = self.has_flow_effects;
                            self.has_flow_effects = false;
                            self.bind_logical_like_expression(
                                node,
                                post_expression_label,
                                post_expression_label,
                            );
                            self.current_flow = Some(if self.has_flow_effects {
                                self.flow
                                    .finish_flow_label(post_expression_label, self.unreachable_flow)
                            } else {
                                save_current_flow.expect("flow")
                            });
                            if !self.has_flow_effects {
                                self.has_flow_effects = save_has_flow_effects;
                            }
                        } else {
                            let true_target =
                                self.current_true_target.expect("conditional targets");
                            let false_target =
                                self.current_false_target.expect("conditional targets");
                            self.bind_logical_like_expression(node, true_target, false_target);
                        }
                        stack[top].skip = true;
                    }
                    stack[top].stage = Stage::Left;
                }
                Stage::Left => {
                    stack[top].stage = Stage::Operator;
                    if !stack[top].skip {
                        if let Some(left) = left {
                            if matches!(
                                &self.source.arena.node(left).data(),
                                NodeData::BinaryExpression(_)
                            ) && !is_destructuring_assignment(self.source, left)
                            {
                                stack.push(Frame {
                                    node: left,
                                    stage: Stage::Enter,
                                    skip: false,
                                });
                            } else {
                                self.bind(Some(left));
                                if operator == SyntaxKind::CommaToken {
                                    self.maybe_bind_expression_flow_if_call(left);
                                }
                            }
                        }
                    }
                }
                Stage::Operator => {
                    stack[top].stage = Stage::Right;
                    if !stack[top].skip {
                        self.bind(operator_token);
                    }
                }
                Stage::Right => {
                    stack[top].stage = Stage::Exit;
                    if !stack[top].skip {
                        if let Some(right) = right {
                            if matches!(
                                &self.source.arena.node(right).data(),
                                NodeData::BinaryExpression(_)
                            ) && !is_destructuring_assignment(self.source, right)
                            {
                                stack.push(Frame {
                                    node: right,
                                    stage: Stage::Enter,
                                    skip: false,
                                });
                            } else {
                                self.bind(Some(right));
                                if operator == SyntaxKind::CommaToken {
                                    self.maybe_bind_expression_flow_if_call(right);
                                }
                            }
                        }
                    }
                }
                Stage::Exit => {
                    if !stack[top].skip
                        && is_assignment_operator(operator)
                        && !crate::node_util::is_assignment_target(self.source, node)
                    {
                        if let Some(left) = left {
                            self.bind_assignment_target_flow(left);
                            if operator == SyntaxKind::EqualsToken
                                && kind_of(self.source, left) == SyntaxKind::ElementAccessExpression
                            {
                                if let Some(expression) =
                                    crate::node_util::expression_of(self.source, left)
                                {
                                    if is_narrowable_operand(self.source, expression) {
                                        let current = self.current_flow_id();
                                        self.current_flow = Some(self.create_flow_mutation(
                                            FlowFlags::ARRAY_MUTATION,
                                            current,
                                            node,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                    stack.pop();
                }
            }
        }
    }

    /// tsc-port: bindDeleteExpressionFlow @6.0.3
    /// tsc-hash: 0a96e50bd7680b1e86bc2427535f9ccb8b0df1a00d3968ffa95abfefd50f9339
    /// tsc-span: _tsc.js:43640-43645
    fn bind_delete_expression_flow(&mut self, node: NodeId) {
        self.bind_each_child(node);
        if let Some(expression) = crate::node_util::expression_of(self.source, node) {
            if kind_of(self.source, expression) == SyntaxKind::PropertyAccessExpression {
                self.bind_assignment_target_flow(expression);
            }
        }
    }

    /// tsc-port: bindConditionalExpressionFlow @6.0.3
    /// tsc-hash: 57da403f84a7baf092a640a2e491aa37119d7ddb6ac7a97bef43d64cd7d249bc
    /// tsc-span: _tsc.js:43646-43670
    fn bind_conditional_expression_flow(&mut self, node: NodeId) {
        let (condition, question_token, when_true, colon_token, when_false) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::ConditionalExpression => {
                    let data = binding_node
                        .as_conditional_expression()
                        .expect("selected payload kind");
                    (
                        data.condition,
                        data.question_token,
                        data.when_true,
                        data.colon_token,
                        data.when_false,
                    )
                }
                _ => (None, None, None, None, None),
            }
        };
        let true_label = self.flow.create_branch_label();
        let false_label = self.flow.create_branch_label();
        let post_expression_label = self.flow.create_branch_label();
        let save_current_flow = self.current_flow;
        let save_has_flow_effects = self.has_flow_effects;
        self.has_flow_effects = false;
        self.bind_condition(condition, true_label, false_label);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(true_label, self.unreachable_flow),
        );
        if self.in_return_position {
            self.node_flow_when_true
                .insert(node, self.current_flow_id());
        }
        self.bind(question_token);
        self.bind(when_true);
        let current = self.current_flow_id();
        self.flow.add_antecedent(post_expression_label, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(false_label, self.unreachable_flow),
        );
        if self.in_return_position {
            self.node_flow_when_false
                .insert(node, self.current_flow_id());
        }
        self.bind(colon_token);
        self.bind(when_false);
        let current = self.current_flow_id();
        self.flow.add_antecedent(post_expression_label, current);
        self.current_flow = Some(if self.has_flow_effects {
            self.flow
                .finish_flow_label(post_expression_label, self.unreachable_flow)
        } else {
            save_current_flow.expect("flow")
        });
        if !self.has_flow_effects {
            self.has_flow_effects = save_has_flow_effects;
        }
    }

    /// tsc-port: bindInitializedVariableFlow @6.0.3
    /// tsc-hash: e9c164569b121158d5f60d39b927cd18f698f4fc16a6f75e6005313c69080950
    /// tsc-span: _tsc.js:43671-43680
    fn bind_initialized_variable_flow(&mut self, node: NodeId, in_for_in_or_of: bool) {
        let kind = kind_of(self.source, node);
        let name = if kind == SyntaxKind::OmittedExpression {
            None
        } else {
            name_field_of(self.source, node)
        };
        if let Some(name) = name {
            if is_binding_pattern(self.source, name) {
                let elements = {
                    let binding_node = self.source.arena.node(name);
                    match binding_node.kind {
                        SyntaxKind::ObjectBindingPattern => {
                            let data = binding_node
                                .as_object_binding_pattern()
                                .expect("selected payload kind");
                            data.elements
                        }
                        SyntaxKind::ArrayBindingPattern => {
                            let data = binding_node
                                .as_array_binding_pattern()
                                .expect("selected payload kind");
                            data.elements
                        }
                        _ => None,
                    }
                };
                if let Some(elements) = elements {
                    for &child in &self.source.arena.node_array(elements).nodes.to_vec() {
                        self.bind_initialized_variable_flow(child, false);
                    }
                }
                return;
            }
        }
        let current = self.current_flow_id();
        let assignment = self.create_flow_mutation(FlowFlags::ASSIGNMENT, current, node);
        if !in_for_in_or_of
            && matches!(
                kind,
                SyntaxKind::VariableDeclaration | SyntaxKind::BindingElement
            )
        {
            self.flow.mark_declaration_assignment(assignment);
        }
        self.current_flow = Some(assignment);
    }

    /// tsc-port: bindVariableDeclarationFlow @6.0.3
    /// tsc-hash: 1b30e73478c8185ef0b6e2bb36c779b0945d773d6b8637893275fac3d51bd00e
    /// tsc-span: _tsc.js:43681-43686
    fn bind_variable_declaration_flow(&mut self, node: NodeId) {
        self.bind_each_child(node);
        let has_initializer = matches!(
            &self.source.arena.node(node).data(),
            NodeData::VariableDeclaration(data) if data.initializer.is_some()
        );
        let in_for_in_or_of = parent_of(self.source, node)
            .and_then(|parent| parent_of(self.source, parent))
            .is_some_and(|grand| {
                matches!(
                    kind_of(self.source, grand),
                    SyntaxKind::ForInStatement | SyntaxKind::ForOfStatement
                )
            });
        if has_initializer || in_for_in_or_of {
            self.bind_initialized_variable_flow(node, in_for_in_or_of);
        }
    }

    /// tsc-port: bindBindingElementFlow @6.0.3
    /// tsc-hash: a350373b131651a09ae1ed6ce8b980cf704ae1398f868ec861cdaf089af6b0c9
    /// tsc-span: _tsc.js:43687-43692
    fn bind_binding_element_flow(&mut self, node: NodeId) {
        let (dot_dot_dot_token, property_name, name, initializer) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::BindingElement => {
                    let data = binding_node
                        .as_binding_element()
                        .expect("selected payload kind");
                    (
                        data.dot_dot_dot_token,
                        data.property_name,
                        data.name,
                        data.initializer,
                    )
                }
                _ => (None, None, None, None),
            }
        };
        self.bind(dot_dot_dot_token);
        self.bind(property_name);
        self.bind_initializer_flow(initializer);
        self.bind(name);
    }

    /// tsc-port: bindParameterFlow @6.0.3
    /// tsc-hash: 79804688366a59b30a203f52894bd834b1fbb753478a5d56736e2cd2144ffe0a
    /// tsc-span: _tsc.js:43693-43700
    fn bind_parameter_flow(&mut self, node: NodeId) {
        let (modifiers, dot_dot_dot_token, question_token, parameter_type, initializer, name) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::Parameter => {
                    let data = binding_node.as_parameter().expect("selected payload kind");
                    (
                        data.modifiers,
                        data.dot_dot_dot_token,
                        data.question_token,
                        data.r#type,
                        data.initializer,
                        data.name,
                    )
                }
                _ => (None, None, None, None, None, None),
            }
        };
        self.bind_each(modifiers);
        self.bind(dot_dot_dot_token);
        self.bind(question_token);
        self.bind(parameter_type);
        self.bind_initializer_flow(initializer);
        self.bind(name);
    }

    /// tsc-port: bindInitializer @6.0.3
    /// tsc-hash: 4a1239769d7cef557f1ed5146caaa60cfa28d5564ac3676be8ad3aa301fedd88
    /// tsc-span: _tsc.js:43701-43714
    ///
    /// An initializer's flow merges the pre-initializer flow (the
    /// initializer may not run).
    fn bind_initializer_flow(&mut self, node: Option<NodeId>) {
        let Some(node) = node else { return };
        let entry_flow = self.current_flow_id();
        self.bind(Some(node));
        let current = self.current_flow_id();
        if entry_flow == self.unreachable_flow || entry_flow == current {
            return;
        }
        let exit_flow = self.flow.create_branch_label();
        self.flow.add_antecedent(exit_flow, entry_flow);
        self.flow.add_antecedent(exit_flow, current);
        self.current_flow = Some(
            self.flow
                .finish_flow_label(exit_flow, self.unreachable_flow),
        );
    }

    // ---- optional-chain flow binders ----

    /// tsc-port: bindOptionalExpression @6.0.3
    /// tsc-hash: 9d2aea548efddd8a4126bba700e6d29e6ef214690726bf076c97daf8e2904541
    /// tsc-span: _tsc.js:43744-43750
    fn bind_optional_expression(
        &mut self,
        node: NodeId,
        true_target: FlowId,
        false_target: FlowId,
    ) {
        self.do_with_conditional_branches(
            |binder, value| binder.bind(value),
            Some(node),
            true_target,
            false_target,
        );
        if !crate::node_util::is_optional_chain(self.source, node)
            || crate::node_util::is_outermost_optional_chain(self.source, node)
        {
            let current = self.current_flow_id();
            let true_condition =
                self.create_flow_condition(FlowFlags::TRUE_CONDITION, current, Some(node));
            self.flow.add_antecedent(true_target, true_condition);
            let false_condition =
                self.create_flow_condition(FlowFlags::FALSE_CONDITION, current, Some(node));
            self.flow.add_antecedent(false_target, false_condition);
        }
    }

    /// tsc-port: bindOptionalChainRest @6.0.3
    /// tsc-hash: f06ce5b13af97ecb0dcf462fb0eba0b14547d67e28ad2f965b1a6bf290d08976
    /// tsc-span: _tsc.js:43751-43767
    fn bind_optional_chain_rest(&mut self, node: NodeId) {
        let binding_node = self.source.arena.node(node);
        match binding_node.kind {
            SyntaxKind::PropertyAccessExpression => {
                let data = binding_node
                    .as_property_access_expression()
                    .expect("selected payload kind");

                let (question_dot_token, name) = (data.question_dot_token, data.name);
                self.bind(question_dot_token);
                self.bind(name);
            }
            SyntaxKind::ElementAccessExpression => {
                let data = binding_node
                    .as_element_access_expression()
                    .expect("selected payload kind");

                let (question_dot_token, argument) =
                    (data.question_dot_token, data.argument_expression);
                self.bind(question_dot_token);
                self.bind(argument);
            }
            SyntaxKind::CallExpression => {
                let data = binding_node
                    .as_call_expression()
                    .expect("selected payload kind");

                let (question_dot_token, type_arguments, arguments) =
                    (data.question_dot_token, data.type_arguments, data.arguments);
                self.bind(question_dot_token);
                self.bind_each(type_arguments);
                self.bind_each(arguments);
            }
            _ => {}
        }
    }

    /// tsc-port: bindOptionalChain @6.0.3
    /// tsc-hash: 33e2cda303a0227dc386f343bb42fda092922bc3bc892940864e68ba4af86053
    /// tsc-span: _tsc.js:43768-43779
    fn bind_optional_chain(&mut self, node: NodeId, true_target: FlowId, false_target: FlowId) {
        let pre_chain_label = if crate::node_util::is_optional_chain_root(self.source, node) {
            Some(self.flow.create_branch_label())
        } else {
            None
        };
        if let Some(expression) = crate::node_util::expression_of(self.source, node) {
            self.bind_optional_expression(
                expression,
                pre_chain_label.unwrap_or(true_target),
                false_target,
            );
        }
        if let Some(pre_chain_label) = pre_chain_label {
            self.current_flow = Some(
                self.flow
                    .finish_flow_label(pre_chain_label, self.unreachable_flow),
            );
        }
        let saved_true_target = self.current_true_target;
        let saved_false_target = self.current_false_target;
        self.current_true_target = Some(true_target);
        self.current_false_target = Some(false_target);
        self.bind_optional_chain_rest(node);
        self.current_true_target = saved_true_target;
        self.current_false_target = saved_false_target;
        if crate::node_util::is_outermost_optional_chain(self.source, node) {
            let current = self.current_flow_id();
            let true_condition =
                self.create_flow_condition(FlowFlags::TRUE_CONDITION, current, Some(node));
            self.flow.add_antecedent(true_target, true_condition);
            let false_condition =
                self.create_flow_condition(FlowFlags::FALSE_CONDITION, current, Some(node));
            self.flow.add_antecedent(false_target, false_condition);
        }
    }

    /// tsc-port: bindOptionalChainFlow @6.0.3
    /// tsc-hash: e3ef4218ed25f7f8630734686541cb50cb14a5086d9ca4e6c81b121b2a44ca41
    /// tsc-span: _tsc.js:43780-43791
    fn bind_optional_chain_flow(&mut self, node: NodeId) {
        if is_top_level_logical_expression(self.source, node) {
            let post_expression_label = self.flow.create_branch_label();
            let save_current_flow = self.current_flow;
            let save_has_flow_effects = self.has_flow_effects;
            self.bind_optional_chain(node, post_expression_label, post_expression_label);
            self.current_flow = Some(if self.has_flow_effects {
                self.flow
                    .finish_flow_label(post_expression_label, self.unreachable_flow)
            } else {
                save_current_flow.expect("flow")
            });
            if !self.has_flow_effects {
                self.has_flow_effects = save_has_flow_effects;
            }
        } else {
            let true_target = self.current_true_target.expect("conditional targets");
            let false_target = self.current_false_target.expect("conditional targets");
            self.bind_optional_chain(node, true_target, false_target);
        }
    }

    /// tsc-port: bindNonNullExpressionFlow @6.0.3
    /// tsc-hash: ea50c237a4523892f9a86705b03d494899d7dbbdb7726f388754773df73d805e
    /// tsc-span: _tsc.js:43792-43798
    fn bind_non_null_expression_flow(&mut self, node: NodeId) {
        if crate::node_util::is_optional_chain(self.source, node) {
            self.bind_optional_chain_flow(node);
        } else {
            self.bind_each_child(node);
        }
    }

    /// tsc-port: bindAccessExpressionFlow @6.0.3
    /// tsc-hash: 49bbf8df49c9119ead92e3dbaf3c06abd5a41e01ae20ff59cd7735b03eac9709
    /// tsc-span: _tsc.js:43799-43805
    fn bind_access_expression_flow(&mut self, node: NodeId) {
        if crate::node_util::is_optional_chain(self.source, node) {
            self.bind_optional_chain_flow(node);
        } else {
            self.bind_each_child(node);
        }
    }

    /// tsc-port: bindCallExpressionFlow @6.0.3
    /// tsc-hash: 6c23347d48d9e4dfd8f7d6459b2db901236604f0202d523359292aebd4e9f24b
    /// tsc-span: _tsc.js:43806-43828
    fn bind_call_expression_flow(&mut self, node: NodeId) {
        let (expression, type_arguments, arguments) = {
            let binding_node = self.source.arena.node(node);
            match binding_node.kind {
                SyntaxKind::CallExpression => {
                    let data = binding_node
                        .as_call_expression()
                        .expect("selected payload kind");

                    (data.expression, data.type_arguments, data.arguments)
                }
                _ => (None, None, None),
            }
        };
        if crate::node_util::is_optional_chain(self.source, node) {
            self.bind_optional_chain_flow(node);
        } else if let Some(expression) = expression {
            let expr = crate::node_util::skip_parentheses_pub(self.source, expression);
            if matches!(
                kind_of(self.source, expr),
                SyntaxKind::FunctionExpression | SyntaxKind::ArrowFunction
            ) {
                self.bind_each(type_arguments);
                self.bind_each(arguments);
                self.bind(Some(expression));
            } else {
                self.bind_each_child(node);
                if kind_of(self.source, expression) == SyntaxKind::SuperKeyword {
                    let current = self.current_flow_id();
                    self.current_flow = Some(self.create_flow_call(current, node));
                }
            }
        }
        if let Some(expression) = expression {
            if let NodeData::PropertyAccessExpression(data) =
                &self.source.arena.node(expression).data()
            {
                let (name, target) = (data.name, data.expression);
                if let (Some(name), Some(target)) = (name, target) {
                    if kind_of(self.source, name) == SyntaxKind::Identifier
                        && is_narrowable_operand(self.source, target)
                        && crate::node_util::is_push_or_unshift_identifier(self.source, name)
                    {
                        let current = self.current_flow_id();
                        self.current_flow = Some(self.create_flow_mutation(
                            FlowFlags::ARRAY_MUTATION,
                            current,
                            node,
                        ));
                    }
                }
            }
        }
    }
}

/// tsc isStatementCondition (43151).
fn is_statement_condition(source: &tsc_syntax::SourceFile, node: NodeId) -> bool {
    let Some(parent) = parent_of(source, node) else {
        return false;
    };
    let binding_node = source.arena.node(parent);
    match binding_node.kind {
        SyntaxKind::IfStatement => {
            let data = binding_node
                .as_if_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::WhileStatement => {
            let data = binding_node
                .as_while_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::DoStatement => {
            let data = binding_node
                .as_do_statement()
                .expect("selected payload kind");
            data.expression == Some(node)
        }
        SyntaxKind::ForStatement => {
            let data = binding_node
                .as_for_statement()
                .expect("selected payload kind");
            data.condition == Some(node)
        }
        SyntaxKind::ConditionalExpression => {
            let data = binding_node
                .as_conditional_expression()
                .expect("selected payload kind");
            data.condition == Some(node)
        }
        _ => false,
    }
}

/// tsc isLogicalExpression (43164): unwraps parens and `!`.
fn is_logical_expression(source: &tsc_syntax::SourceFile, mut node: NodeId) -> bool {
    loop {
        match &source.arena.node(node).data() {
            NodeData::ParenthesizedExpression(data) => match data.expression {
                Some(expression) => node = expression,
                None => return false,
            },
            NodeData::PrefixUnaryExpression(data)
                if data.operator == SyntaxKind::ExclamationToken =>
            {
                match data.operand {
                    Some(operand) => node = operand,
                    None => return false,
                }
            }
            _ => return crate::node_util::is_logical_or_coalescing_binary_expression(source, node),
        }
    }
}

/// tsc isTopLevelLogicalExpression (43178).
#[allow(clippy::nonminimal_bool)] // the return expression mirrors the tsc source shape
fn is_top_level_logical_expression(source: &tsc_syntax::SourceFile, mut node: NodeId) -> bool {
    while let Some(parent) = parent_of(source, node) {
        let is_wrapper = kind_of(source, parent) == SyntaxKind::ParenthesizedExpression
            || matches!(
                &source.arena.node(parent).data(),
                NodeData::PrefixUnaryExpression(data)
                    if data.operator == SyntaxKind::ExclamationToken
            );
        if !is_wrapper {
            break;
        }
        node = parent;
    }
    let Some(parent) = parent_of(source, node) else {
        return true;
    };
    !is_statement_condition(source, node)
        && !is_logical_expression(source, parent)
        && !(crate::node_util::is_optional_chain(source, parent)
            && crate::node_util::expression_of(source, parent) == Some(node))
}

/// tsc: a case/default clause with no statements (bindCaseBlock's
/// fallthrough grouping).
fn clause_statements_empty(source: &tsc_syntax::SourceFile, clause: NodeId) -> bool {
    let binding_node = source.arena.node(clause);
    match binding_node.kind {
        SyntaxKind::CaseClause => {
            let data = binding_node
                .as_case_clause()
                .expect("selected payload kind");
            data.statements
                .map(|statements| source.arena.node_array(statements).nodes.is_empty())
                .unwrap_or(true)
        }
        SyntaxKind::DefaultClause => {
            let data = binding_node
                .as_default_clause()
                .expect("selected payload kind");
            data.statements
                .map(|statements| source.arena.node_array(statements).nodes.is_empty())
                .unwrap_or(true)
        }
        _ => true,
    }
}

/// tsc isDeclarationStatement kind set.
pub fn is_declaration_statement_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::FunctionDeclaration
            | SyntaxKind::MissingDeclaration
            | SyntaxKind::ClassDeclaration
            | SyntaxKind::InterfaceDeclaration
            | SyntaxKind::TypeAliasDeclaration
            | SyntaxKind::EnumDeclaration
            | SyntaxKind::ModuleDeclaration
            | SyntaxKind::ImportDeclaration
            | SyntaxKind::ImportEqualsDeclaration
            | SyntaxKind::ExportDeclaration
            | SyntaxKind::ExportAssignment
            | SyntaxKind::NamespaceExportDeclaration
    )
}

/// tsc removeFileExtension (18749): the longest matching known
/// extension is removed (.d.ts before .ts).
pub fn remove_file_extension(path: JsStr<'_>) -> JsStr<'_> {
    for extension in [
        ".d.ts", ".d.mts", ".d.cts", ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs",
        ".json",
    ] {
        if let Some(stripped) = path.strip_suffix(extension) {
            return stripped;
        }
    }
    path
}

#[cfg(test)]
#[path = "../tests/unit/bind/tests.rs"]
mod tests;

impl tsc_syntax::NodeLookup for BinderWorker<'_> {
    #[inline]
    fn node(&self, id: NodeId) -> &tsc_syntax::Node {
        self.source.arena.node(id)
    }
    #[inline]
    fn node_array(&self, id: NodeArrayId) -> tsc_syntax::NodeArray<'_> {
        self.source.arena.node_array(id)
    }
    #[inline]
    fn text(&self, id: tsc_syntax::TextId) -> &[u8] {
        self.source.arena.text(id)
    }
    #[inline]
    fn text_str(&self, id: tsc_syntax::TextId) -> Option<&str> {
        self.source.arena.text_str(id)
    }
}
