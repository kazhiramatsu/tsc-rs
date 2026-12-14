//! resolveName + resolveEntityName — lexical name resolution (M4 5.1).
//!
//! The scope walk is tsc's createNameResolver closure (19516) with the
//! checker's callbacks (46504). The failure path emits the PLAIN
//! nameNotFoundMessage form only — spelling suggestions
//! (getSuggestedSymbolForNonexistentSymbol) and the
//! checkAndReportErrorFor* alternates are M8 rows, ledgered at
//! on_failed_to_resolve_symbol.

use std::sync::Arc;
use tsc_binder::node_util::{
    self, body_of, get_immediately_invoked_function_expression, has_syntactic_modifier,
    is_function_like_declaration_kind, is_function_like_kind, is_part_of_parameter_declaration,
};
use tsc_binder::{NameKey, SymbolId, SymbolTable};
use tsc_diagnostics::{gen as diagnostics, DiagnosticCategory, DiagnosticMessage, JsStr, JsString};
use tsc_syntax::{NodeData, NodeId, NodeLookup, Published, SyntaxKind};
use tsc_types::{EscapedName, ModifierFlags, NodeFlags, ScriptTarget, SymbolFlags, TypeFlags};

use crate::state::{CheckResult, CheckerState};

/// The message a failed name lookup reports.
#[derive(Clone, Copy)]
enum NameNotFoundMessage {
    /// The caller's message.
    Message(&'static DiagnosticMessage),
    /// tsgo getCannotFindNameDiagnosticForName of this name. tsgo chooses it
    /// before the lookup; it reads only the name, its parent and the
    /// options, so choosing it when the lookup fails reports the same
    /// message without a string match per resolved identifier.
    ForName(NodeId),
}

/// One raw lookup into the bound document's immutable locals. Meaning,
/// merging, alias resolution and spelling all run outside this table.
#[derive(Clone, Copy)]
pub(crate) struct LocalProbe {
    // The scope position is nonzero, so zero is never a live key.
    key: u64,
    symbol: Option<SymbolId>,
}

impl LocalProbe {
    pub(crate) const EMPTY: Self = Self {
        key: 0,
        symbol: None,
    };
}

pub(crate) const LOCAL_PROBES: usize = 512;

/// Own only what lookup needs before mutably borrowing the checker to resolve
/// aliases. Normal lookups copy one candidate; spelling keeps the original
/// table snapshot so alias resolution cannot change its candidate order.
enum LookupInput {
    Symbol(Option<SymbolId>),
    Snapshot(SymbolTable),
}

impl LookupInput {
    /// tsrs-native: borrow-splitting input for createNameResolver lookups.
    #[inline]
    fn new(table: Option<&SymbolTable>, name: EscapedName, suggestion: bool) -> Self {
        if suggestion {
            Self::snapshot(table)
        } else {
            Self::Symbol(table.and_then(|table| table.get(name)).copied())
        }
    }

    #[cold]
    #[inline(never)]
    fn snapshot(table: Option<&SymbolTable>) -> Self {
        Self::Snapshot(table.cloned().unwrap_or_default())
    }
}

impl<'a> CheckerState<'a> {
    /// tsc-port: getSymbol @6.0.3 (the createNameResolver `lookup`)
    /// tsc-hash: bd2696712b634b49b85269b6fd5118efb5b99ad3e3986e2b7adc77ed494d4746
    /// tsc-span: _tsc.js:47904-47919
    ///
    /// The Alias arm chases the alias TARGET's flags (getSymbolFlags,
    /// M4 5.8d): an alias whose own flags miss `meaning` matches when
    /// its resolved chain carries it.
    pub fn get_symbol_in_table(
        &mut self,
        table: &SymbolTable,
        name: impl NameKey,
        meaning: SymbolFlags,
    ) -> CheckResult<Option<SymbolId>> {
        if meaning.is_empty() {
            return Ok(None);
        }
        let Some(&symbol) = table.get(name) else {
            return Ok(None);
        };
        self.get_symbol_with_meaning(symbol, meaning)
    }

    /// tsrs-native: borrow-splitting worker for the pinned `getSymbol` port;
    /// it accepts an already retrieved symbol so Rust table borrows end before
    /// fallible alias resolution.
    ///
    /// The symbol half of `getSymbol`: merge first, then test the symbol's
    /// own flags and finally the resolved alias chain. Keeping this separate
    /// from the table borrow lets globals and lexical tables share the exact
    /// same meaning filter without cloning either table.
    #[inline(always)]
    pub(crate) fn get_symbol_with_meaning(
        &mut self,
        symbol: SymbolId,
        meaning: SymbolFlags,
    ) -> CheckResult<Option<SymbolId>> {
        if meaning.is_empty() {
            return Ok(None);
        }
        let symbol = self.get_merged_symbol(symbol);
        let flags = self.binder.symbol(symbol).flags;
        if flags.intersects(meaning) {
            return Ok(Some(symbol));
        }
        if flags.intersects(SymbolFlags::ALIAS) {
            let target_flags = self.get_symbol_flags_of(symbol)?;
            if target_flags.intersects(meaning) {
                return Ok(Some(symbol));
            }
        }
        Ok(None)
    }

    /// A scope can be probed from many different name walks. A bound
    /// document's locals, including negative entries, are final before
    /// the checker is created. Only the exact (scope, name) can hit. An
    /// eviction just repeats a table read and a new checker starts empty.
    #[inline]
    fn lookup_local(
        &mut self,
        scope: NodeId,
        name: EscapedName,
        meaning: SymbolFlags,
        suggestion: bool,
        walk: &mut crate::program::WalkLocals<'a>,
    ) -> CheckResult<Option<SymbolId>> {
        if !tsc_binder::published_has_locals(scope) {
            debug_assert!(self.binder.locals_of(scope).is_none());
            return Ok(None);
        }
        if suggestion {
            let table = self
                .binder
                .locals_of_in_walk(scope, &mut self.local_scopes, walk);
            let input = LookupInput::snapshot(table);
            return self.lookup_probe(input, name, meaning, false);
        }
        let key = (u64::from(scope.position()) << 32) | u64::from(name.index());
        let hash = scope.index().wrapping_mul(0x9e37_79b9) ^ name.index();
        let slot = &mut self.local_probes[hash as usize % LOCAL_PROBES];
        let symbol = if slot.key == key {
            debug_assert_eq!(
                slot.symbol,
                self.binder
                    .locals_of(scope)
                    .and_then(|locals| locals.get(name))
                    .copied()
            );
            slot.symbol
        } else {
            let symbol = self
                .binder
                .locals_of_in_walk(scope, &mut self.local_scopes, walk)
                .and_then(|table| table.get(name))
                .copied();
            *slot = LocalProbe { key, symbol };
            symbol
        };
        match symbol {
            Some(symbol) => self.get_symbol_with_meaning(symbol, meaning),
            None => Ok(None),
        }
    }

    /// Resolve the copied candidate or, in suggestion mode, probe the
    /// original table snapshot for an exact match and spelling candidates.
    /// tsc getSuggestionForSymbolNameLookup (75522-75535) — the
    /// capitalized-primitive synthetics exist only at the GLOBALS
    /// level.
    fn lookup_probe(
        &mut self,
        input: LookupInput,
        name: EscapedName,
        meaning: SymbolFlags,
        is_globals: bool,
    ) -> CheckResult<Option<SymbolId>> {
        match input {
            LookupInput::Symbol(Some(symbol)) => self.get_symbol_with_meaning(symbol, meaning),
            LookupInput::Symbol(None) => Ok(None),
            LookupInput::Snapshot(table) => {
                self.lookup_suggestion(table, name, meaning, is_globals)
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn lookup_suggestion(
        &mut self,
        table: SymbolTable,
        name: EscapedName,
        meaning: SymbolFlags,
        is_globals: bool,
    ) -> CheckResult<Option<SymbolId>> {
        if let Some(found) = self.get_symbol_in_table(&table, name, meaning)? {
            return Ok(Some(found));
        }
        let capitalized_primitives: Vec<&'static str> = if is_globals {
            ["string", "number", "boolean", "object", "bigint", "symbol"]
                .iter()
                .copied()
                .filter(|primitive| {
                    let mut capitalized = String::with_capacity(primitive.len());
                    capitalized.push(primitive.as_bytes()[0].to_ascii_uppercase() as char);
                    capitalized.push_str(&primitive[1..]);
                    table.contains_key(&capitalized)
                })
                .collect()
        } else {
            Vec::new()
        };
        // The table is an owned snapshot. Finish spelling here, keeping
        // the candidate vectors out of the ordinary name lookup result.
        let values = table.values().copied().collect();
        drop(table);
        Ok(self.finish_suggestion(values, capitalized_primitives, name, meaning))
    }

    /// The suggestion half (&mut self): synthetic lowercase-primitive
    /// TypeAlias candidates PREPEND (concatenate order), then the
    /// spelling core over the table values in insertion order.
    #[cold]
    #[inline(never)]
    fn finish_suggestion(
        &mut self,
        values: Vec<SymbolId>,
        capitalized_primitives: Vec<&'static str>,
        name: EscapedName,
        meaning: SymbolFlags,
    ) -> Option<SymbolId> {
        let mut candidates = Vec::with_capacity(values.len() + capitalized_primitives.len());
        for primitive in capitalized_primitives {
            candidates.push(self.binder.create_symbol(
                SymbolFlags::TYPE_ALIAS,
                tsc_types::EscapedName::from_identifier_escaped_text(primitive),
            ));
        }
        candidates.extend(values);
        self.sort_symbols_if_stable(&mut candidates);
        self.get_spelling_suggestion_for_name(
            tsc_binder::unescape_leading_underscores(name),
            &candidates,
            meaning,
        )
    }

    /// tsc-port: resolveNameHelper @6.0.3
    /// tsc-hash: 2a965808b21b9b6059de120cec14ef8ce90bb976242d6b8d5c29553b09d3de56
    /// tsc-span: _tsc.js:19534-19803
    ///
    /// Elisions, each FN-only and owned by a later stage:
    /// - the JS `require` fallback (requireSymbol — M2 3.4c residual).
    pub fn resolve_name(
        &mut self,
        location: Option<NodeId>,
        name: impl NameKey,
        meaning: SymbolFlags,
        name_not_found_message: Option<&'static DiagnosticMessage>,
        is_use: bool,
        exclude_globals: bool,
    ) -> CheckResult<Option<SymbolId>> {
        self.resolve_name_full(
            location,
            name.name(),
            meaning,
            name_not_found_message.map(NameNotFoundMessage::Message),
            is_use,
            exclude_globals,
            /*suggestion*/ false,
            /*from_token*/ false,
        )
    }

    /// tsgo `ResolveName` at a token the tree does not keep (the API's
    /// lookup at a position on punctuation or a keyword): tsgo's walk starts
    /// at the token, so the token is the last location at its `parent`.
    pub fn resolve_name_from_token(
        &mut self,
        parent: NodeId,
        name: impl NameKey,
        meaning: SymbolFlags,
        exclude_globals: bool,
    ) -> CheckResult<Option<SymbolId>> {
        self.resolve_name_full(
            Some(parent),
            name.name(),
            meaning,
            /*name_not_found_message*/ None,
            /*is_use*/ true,
            exclude_globals,
            /*suggestion*/ false,
            /*from_token*/ true,
        )
    }

    /// tsc-port: resolveNameForSymbolSuggestion @6.0.3
    /// tsc-hash: add6fe8076fd4f769f84d1d9af8a2d1468945c362e2b78486e074e8ae1d5598a
    /// tsc-span: _tsc.js:75536-75550
    ///
    /// createNameResolver with lookup = getSuggestionForSymbolNameLookup
    /// (75522-75535): the SAME scope walk, each table answering
    /// exact-match-else-spelling — an inner near-miss legitimately
    /// shadows an outer exact match, like tsc.
    pub(crate) fn resolve_name_for_symbol_suggestion(
        &mut self,
        location: Option<NodeId>,
        name: impl NameKey,
        meaning: SymbolFlags,
    ) -> CheckResult<Option<SymbolId>> {
        self.resolve_name_full(
            location,
            name.name(),
            meaning,
            /*name_not_found_message*/ None,
            /*is_use*/ false,
            /*exclude_globals*/ false,
            /*suggestion*/ true,
            /*from_token*/ false,
        )
    }

    /// tsgo (nameresolver.go:48-50): the attributes of `declare module
    /// "*.x" with { ... }` see the scope around the declaration, not its own
    /// locals or exports.
    fn is_module_attributes_scope(&self, location: NodeId, last_location: Option<NodeId>) -> bool {
        last_location.is_some()
            && matches!(self.record_of(location).as_module_declaration(), Some(data) if data.attributes == last_location)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_name_full(
        &mut self,
        location: Option<NodeId>,
        name: EscapedName,
        meaning: SymbolFlags,
        name_not_found_message: Option<NameNotFoundMessage>,
        is_use: bool,
        exclude_globals: bool,
        suggestion: bool,
        from_token: bool,
    ) -> CheckResult<Option<SymbolId>> {
        self.profile_ops[crate::line_profile::OP_RESOLVE_NAME] += 1;
        let original_location = location;
        let mut location = location;
        let mut result: Option<SymbolId> = None;
        let mut last_location: Option<NodeId> = None;
        let mut last_self_reference_location: Option<NodeId> = None;
        let mut property_with_invalid_initializer: Option<NodeId> = None;
        let mut associated_declaration_for_containing_initializer: Option<NodeId> = None;
        let mut within_deferred_context = false;
        // The file of the walk's scopes, found at the first that has locals.
        let mut walk_locals = crate::program::WalkLocals::default();

        'walk: while let Some(loc) = location {
            // These scopes have no resolver switch arm, deferred context,
            // self-reference or const assertion. Blocks also pass through
            // when the binder has not published any locals for them.
            let kind = self.kind_of(loc);
            if PASS_THROUGH_SCOPE_KINDS[kind as usize]
                || (kind == SyntaxKind::Block && !tsc_binder::published_has_locals(loc))
            {
                debug_assert!(self.binder.locals_of(loc).is_none());
                last_location = Some(loc);
                location = self.parent_of(loc);
                continue;
            }
            // The first location of a walk from a token, which is none of
            // the nodes the checks below compare the last location with.
            let after_token = from_token && last_location.is_none();
            // Only the two assertion expressions can stop a lookup of
            // the name "const". Other scopes need no name comparison.
            if matches!(
                kind,
                SyntaxKind::AsExpression | SyntaxKind::TypeAssertionExpression
            ) && name == tsc_types::known_name!("const")
                && self.is_const_assertion(loc)
            {
                return Ok(None);
            }
            if matches!(
                kind,
                SyntaxKind::ModuleDeclaration | SyntaxKind::EnumDeclaration
            ) && last_location.is_some()
                && self.name_of_node(loc) == last_location
            {
                last_location = Some(loc);
                location = self.parent_of(loc);
                continue;
            }
            let loc_is_global_source_file = kind == SyntaxKind::SourceFile
                && !self.binder.is_external_or_common_js_module_of_node(loc);
            if !loc_is_global_source_file {
                if let Some(found) =
                    self.lookup_local(loc, name, meaning, suggestion, &mut walk_locals)?
                {
                    let mut use_result = true;
                    let result_flags = self.binder.symbol(found).flags;
                    if self.is_module_attributes_scope(loc, last_location) {
                        use_result = false;
                    } else if is_function_like_kind(kind)
                        && (after_token
                            || last_location.is_some()
                                && last_location != body_of(&tsc_syntax::Published, loc))
                    {
                        // Type parameters of a function are in scope
                        // only in the return type and parameter list
                        // (Synthesized fake scopes are a services
                        // construct — no synthesized nodes exist).
                        if meaning.intersects(result_flags)
                            && (meaning & result_flags).intersects(SymbolFlags::TYPE)
                            && last_location
                                .is_none_or(|last| self.kind_of(last) != SyntaxKind::JSDoc)
                        {
                            // A reparsed JavaScript `@template` type
                            // parameter is a child of the function in
                            // tsgo, like a written one.
                            use_result = if result_flags.intersects(SymbolFlags::TYPE_PARAMETER) {
                                (last_location.is_some()
                                    && last_location == self.type_annotation_of(loc))
                                    || last_location.is_some_and(|l| {
                                        matches!(
                                            self.kind_of(l),
                                            SyntaxKind::Parameter
                                                | SyntaxKind::JSDocParameterTag
                                                | SyntaxKind::JSDocReturnTag
                                                | SyntaxKind::JSDocTemplateTag
                                                | SyntaxKind::TypeParameter
                                        )
                                    })
                            } else {
                                false
                            };
                        }
                        if (meaning & result_flags).intersects(SymbolFlags::VARIABLE) {
                            if self.use_outer_variable_scope_in_parameter(found, loc, last_location)
                            {
                                use_result = false;
                            } else if result_flags.intersects(SymbolFlags::FUNCTION_SCOPED_VARIABLE)
                            {
                                // A hosted `@param` type is reparsed into
                                // the parameter in tsgo, a hosted `@returns`
                                // type into the return type annotation (the
                                // parameter a `name is T` predicate names).
                                use_result = last_location.is_some_and(|l| {
                                    matches!(
                                        self.kind_of(l),
                                        SyntaxKind::Parameter | SyntaxKind::JSDocParameterTag
                                    )
                                }) || (last_location.is_some()
                                    && (last_location == self.type_annotation_of(loc)
                                        || last_location.is_some_and(|l| {
                                            self.kind_of(l) == SyntaxKind::JSDocReturnTag
                                        }))
                                    && self.binder.symbol(found).value_declaration.is_some_and(
                                        |d| {
                                            self.find_ancestor_of_kind(d, SyntaxKind::Parameter)
                                                .is_some()
                                        },
                                    ));
                            }
                        }
                    } else if kind == SyntaxKind::ConditionalType {
                        // Type parameters declared in an infer are
                        // in scope in the TRUE branch only.
                        let Some(data) = self.record_of(loc).as_conditional_type() else {
                            unreachable!("ConditionalType kind implies payload");
                        };
                        use_result = last_location == data.true_type;
                    }
                    if use_result {
                        result = Some(found);
                        break 'walk;
                    }
                }
            }
            // A block can have locals. After that probe it has no further
            // scope, deferred-context, or self-reference effects.
            if kind == SyntaxKind::Block {
                last_location = Some(loc);
                location = self.parent_of(loc);
                continue;
            }
            within_deferred_context =
                within_deferred_context || self.get_is_deferred_context(loc, kind, last_location);
            match kind {
                SyntaxKind::SourceFile | SyntaxKind::ModuleDeclaration => {
                    let is_source_file = kind == SyntaxKind::SourceFile;
                    if (is_source_file && loc_is_global_source_file)
                        || (!is_source_file && self.is_module_attributes_scope(loc, last_location))
                    {
                        // falls out of the switch (globals handled at
                        // the walk's end).
                    } else {
                        // getSymbolOfDeclaration (19586): merged
                        // namespaces expose the UNION exports table.
                        let module_symbol = self
                            .binder
                            .node_symbol(loc)
                            .map(|s| self.get_merged_symbol(s));
                        let module_exports =
                            module_symbol.map(|s| &**self.binder.symbol(s).exports());
                        if is_source_file
                            || (kind == SyntaxKind::ModuleDeclaration
                                && self.node_flags(loc) & NodeFlags::AMBIENT.bits() != 0
                                && !node_util::is_global_scope_augmentation(&Published, loc))
                        {
                            // Default exports are not looked up by
                            // local name...
                            if let Some(&default_export) = module_exports
                                .and_then(|exports| exports.get(tsc_types::known_name!("default")))
                            {
                                let local = self.local_symbol_for_export_default(default_export);
                                if let Some(local) = local {
                                    if self.binder.symbol(default_export).flags.intersects(meaning)
                                        && self.binder.symbol(local).escaped_name == name
                                    {
                                        result = Some(default_export);
                                        break 'walk;
                                    }
                                }
                            }
                            // ...and export specifiers/namespace
                            // exports of the name are alias-only: skip
                            // the module-exports lookup for them.
                            if let Some(&module_export) =
                                module_exports.and_then(|exports| exports.get(name))
                            {
                                let export_symbol = self.binder.symbol(module_export);
                                if export_symbol.flags == SymbolFlags::ALIAS
                                    && (self
                                        .declaration_of_kind(
                                            module_export,
                                            SyntaxKind::ExportSpecifier,
                                        )
                                        .is_some()
                                        || self
                                            .declaration_of_kind(
                                                module_export,
                                                SyntaxKind::NamespaceExport,
                                            )
                                            .is_some())
                                {
                                    // break out of the switch only
                                    location = self.advance_walk(
                                        &mut last_location,
                                        &mut last_self_reference_location,
                                        loc,
                                        kind,
                                    );
                                    continue 'walk;
                                }
                            }
                        }
                        if name != tsc_types::InternalSymbolName::DEFAULT {
                            let masked = meaning & SymbolFlags::MODULE_MEMBER;
                            let input = LookupInput::new(module_exports, name, suggestion);
                            if let Some(found) = self.lookup_probe(input, name, masked, false)? {
                                let is_cjs = is_source_file
                                    && self
                                        .binder
                                        .file(self.binder.file_index_of_node(loc))
                                        .common_js_module_indicator
                                        .is_some();
                                let is_jsdoc_type_alias = self
                                    .binder
                                    .symbol(found)
                                    .declarations()
                                    .iter()
                                    .copied()
                                    .any(|declaration| self.is_jsdoc_type_alias(declaration));
                                if !is_cjs || is_jsdoc_type_alias {
                                    result = Some(found);
                                    break 'walk;
                                }
                            }
                        }
                    }
                }
                SyntaxKind::EnumDeclaration => {
                    // getSymbolOfDeclaration (19609).
                    let exports = self
                        .binder
                        .node_symbol(loc)
                        .map(|s| self.get_merged_symbol(s))
                        .map(|s| &**self.binder.symbol(s).exports());
                    let masked = meaning & SymbolFlags::ENUM_MEMBER;
                    let input = LookupInput::new(exports, name, suggestion);
                    if let Some(found) = self.lookup_probe(input, name, masked, false)? {
                        if name_not_found_message.is_some()
                            && (self.options.isolated_modules == Some(true)
                                || self.options.verbatim_module_syntax == Some(true))
                            && !self.binder.flags_of(loc).intersects(NodeFlags::AMBIENT)
                            && self.binder.symbol(found).value_declaration.is_some_and(
                                |declaration| {
                                    self.binder.file_index_of_node(loc)
                                        != self.binder.file_index_of_node(declaration)
                                },
                            )
                        {
                            let enum_symbol = self.get_symbol_of_declaration(loc)?;
                            let enum_name = self.binder.symbol(enum_symbol).escaped_name;
                            let display = tsc_binder::unescape_leading_underscores(name);
                            let qualified = crate::concat_js(&[
                                &tsc_binder::unescape_leading_underscores(enum_name),
                                &".",
                                &display,
                            ]);
                            let option_name = if self.options.verbatim_module_syntax == Some(true) {
                                "verbatimModuleSyntax"
                            } else {
                                "isolatedModules"
                            };
                            self.error_at_js(
                                original_location,
                                &diagnostics::Cannot_access_0_from_another_file_without_qualification_when_1_is_enabled_Use_2_instead,
                                &[display, option_name.into(), qualified.as_js()],
                            );
                        }
                        result = Some(found);
                        break 'walk;
                    }
                }
                SyntaxKind::PropertyDeclaration => {
                    if !self.is_static_node(loc) {
                        if let Some(class) = self.parent_of(loc) {
                            if let Some(ctor) = self.find_constructor_declaration(class) {
                                if let Some(ctor_locals) = self.binder.locals_of(ctor) {
                                    let input =
                                        LookupInput::new(Some(ctor_locals), name, suggestion);
                                    let masked = meaning & SymbolFlags::VALUE;
                                    if self.lookup_probe(input, name, masked, false)?.is_some() {
                                        property_with_invalid_initializer = Some(loc);
                                    }
                                }
                            }
                        }
                    }
                }
                SyntaxKind::ClassDeclaration
                | SyntaxKind::ClassExpression
                | SyntaxKind::InterfaceDeclaration => {
                    // getSymbolOfDeclaration (19636): merged interface
                    // declarations see type parameters/members from
                    // EVERY declaration (lib interfaces merge).
                    let members = self
                        .binder
                        .node_symbol(loc)
                        .map(|s| self.get_merged_symbol(s))
                        .map(|s| &**self.binder.symbol(s).members());
                    let masked = meaning & SymbolFlags::TYPE;
                    let input = LookupInput::new(members, name, suggestion);
                    if let Some(found) = self.lookup_probe(input, name, masked, false)? {
                        if self.is_type_parameter_symbol_declared_in_container(found, loc) {
                            if last_location.is_some_and(|l| self.is_static_node(l)) {
                                if name_not_found_message.is_some() {
                                    self.error_at(
                                        original_location,
                                        &diagnostics::Static_members_cannot_reference_class_type_parameters,
                                        &[],
                                    );
                                }
                                return Ok(None);
                            }
                            result = Some(found);
                            break 'walk;
                        }
                    }
                    if kind == SyntaxKind::ClassExpression && meaning.intersects(SymbolFlags::CLASS)
                    {
                        let Some(data) = self.record_of(loc).as_class_expression() else {
                            unreachable!("ClassExpression kind implies payload");
                        };
                        if let Some(class_name) = data.name {
                            if self.identifier_name_of(class_name) == Some(name) {
                                result = self.binder.node_symbol(loc);
                                if result.is_some() {
                                    break 'walk;
                                }
                            }
                        }
                    }
                }
                SyntaxKind::ExpressionWithTypeArguments => {
                    let Some(data) = self.record_of(loc).as_expression_with_type_arguments() else {
                        unreachable!("kind implies payload");
                    };
                    if last_location == data.expression
                        && self
                            .parent_of(loc)
                            .is_some_and(|clause| self.heritage_clause_is_extends(clause))
                    {
                        let container = self
                            .parent_of(loc)
                            .and_then(|clause| self.parent_of(clause));
                        if let Some(container) = container {
                            if matches!(
                                self.kind_of(container),
                                SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
                            ) {
                                let members = self
                                    .binder
                                    .node_symbol(container)
                                    // getSymbolOfDeclaration (19660).
                                    .map(|s| self.get_merged_symbol(s))
                                    .map(|s| &**self.binder.symbol(s).members());
                                let masked = meaning & SymbolFlags::TYPE;
                                let input = LookupInput::new(members, name, suggestion);
                                if self.lookup_probe(input, name, masked, false)?.is_some() {
                                    if name_not_found_message.is_some() {
                                        self.error_at(
                                            original_location,
                                            &diagnostics::Base_class_expressions_cannot_reference_class_type_parameters,
                                            &[],
                                        );
                                    }
                                    return Ok(None);
                                }
                            }
                        }
                    }
                }
                SyntaxKind::ComputedPropertyName => {
                    let grandparent = self
                        .parent_of(loc)
                        .and_then(|parent| self.parent_of(parent));
                    if let Some(grandparent) = grandparent {
                        if matches!(
                            self.kind_of(grandparent),
                            SyntaxKind::ClassDeclaration
                                | SyntaxKind::ClassExpression
                                | SyntaxKind::InterfaceDeclaration
                        ) {
                            let members = self
                                .binder
                                .node_symbol(grandparent)
                                // getSymbolOfDeclaration (19679).
                                .map(|s| self.get_merged_symbol(s))
                                .map(|s| &**self.binder.symbol(s).members());
                            let masked = meaning & SymbolFlags::TYPE;
                            let input = LookupInput::new(members, name, suggestion);
                            if self.lookup_probe(input, name, masked, false)?.is_some() {
                                if name_not_found_message.is_some() {
                                    self.error_at(
                                        original_location,
                                        &diagnostics::A_computed_property_name_cannot_reference_a_type_parameter_from_its_containing_type,
                                        &[],
                                    );
                                }
                                return Ok(None);
                            }
                        }
                    }
                }
                SyntaxKind::MethodDeclaration
                | SyntaxKind::Constructor
                | SyntaxKind::GetAccessor
                | SyntaxKind::SetAccessor
                | SyntaxKind::FunctionDeclaration => {
                    if meaning.intersects(SymbolFlags::VARIABLE)
                        && name == tsc_types::known_name!("arguments")
                    {
                        result = Some(self.arguments_symbol);
                        break 'walk;
                    }
                }
                SyntaxKind::FunctionExpression => {
                    if meaning.intersects(SymbolFlags::VARIABLE)
                        && name == tsc_types::known_name!("arguments")
                    {
                        result = Some(self.arguments_symbol);
                        break 'walk;
                    }
                    if meaning.intersects(SymbolFlags::FUNCTION) {
                        let Some(data) = self.record_of(loc).as_function_expression() else {
                            unreachable!("kind implies payload");
                        };
                        if let Some(function_name) = data.name {
                            if self.identifier_name_of(function_name) == Some(name) {
                                result = self.binder.node_symbol(loc);
                                if result.is_some() {
                                    break 'walk;
                                }
                            }
                        }
                    }
                }
                SyntaxKind::Decorator => {
                    // Decorators are resolved outside the parameter/
                    // class-element they annotate.
                    let mut hop = loc;
                    if let Some(parent) = self.parent_of(hop) {
                        if self.kind_of(parent) == SyntaxKind::Parameter {
                            hop = parent;
                        }
                    }
                    if let Some(parent) = self.parent_of(hop) {
                        if self.is_class_element_kind(parent)
                            || self.kind_of(parent) == SyntaxKind::ClassDeclaration
                        {
                            hop = parent;
                        }
                    }
                    location = self.advance_walk(
                        &mut last_location,
                        &mut last_self_reference_location,
                        hop,
                        self.kind_of(hop),
                    );
                    continue 'walk;
                }
                // tsgo reparses these tags into statements placed before the
                // host's statement in the nearest source-file, block or module
                // block statement list (parser.go:610-642 moves them out of
                // class bodies, object literals, case clauses and parameter
                // lists), so names resolve from that list, not from the host.
                // Only a JavaScript file is reparsed: in a TypeScript file the
                // tags stay under their host, whose type parameters a
                // `@typedef`'s types see (webpack-dev-middleware's
                // `middleware.d.ts`: `Response` in a `@property` type is the
                // host function's type parameter, not the global).
                SyntaxKind::JSDocTypedefTag
                | SyntaxKind::JSDocCallbackTag
                | SyntaxKind::JSDocImportTag
                    if self.is_in_js_file(loc) =>
                {
                    // A namespaced alias is reparsed inside its namespaces
                    // (reparser.go wrapInJSDocNamespace), so names resolve
                    // from their exports first, innermost first.
                    for namespace in self.jsdoc_alias_namespaces(loc) {
                        let exports = self
                            .binder
                            .node_symbol(namespace)
                            .map(|s| self.get_merged_symbol(s))
                            .map(|s| &**self.binder.symbol(s).exports());
                        let masked = meaning & SymbolFlags::MODULE_MEMBER;
                        let input = LookupInput::new(exports, name, suggestion);
                        if let Some(found) = self.lookup_probe(input, name, masked, false)? {
                            result = Some(found);
                            break 'walk;
                        }
                    }
                    if let Some(hop) = self
                        .get_jsdoc_root(loc)
                        .and_then(|document| self.parent_of(document))
                        .map(|host| self.reparsed_statement_position(host))
                    {
                        location = self.advance_walk(
                            &mut last_location,
                            &mut last_self_reference_location,
                            hop,
                            self.kind_of(hop),
                        );
                        continue 'walk;
                    }
                }
                SyntaxKind::Parameter => {
                    let Some(data) = self.record_of(loc).as_parameter() else {
                        unreachable!("kind implies payload");
                    };
                    if last_location.is_some()
                        && (last_location == data.initializer
                            || (last_location == data.name
                                && last_location
                                    .is_some_and(|l| node_util::is_binding_pattern(&Published, l))))
                        && associated_declaration_for_containing_initializer.is_none()
                    {
                        associated_declaration_for_containing_initializer = Some(loc);
                    }
                }
                SyntaxKind::BindingElement => {
                    let Some(data) = self.record_of(loc).as_binding_element() else {
                        unreachable!("kind implies payload");
                    };
                    if last_location.is_some()
                        && (last_location == data.initializer
                            || (last_location == data.name
                                && last_location
                                    .is_some_and(|l| node_util::is_binding_pattern(&Published, l))))
                        && is_part_of_parameter_declaration(&tsc_syntax::Published, loc)
                        && associated_declaration_for_containing_initializer.is_none()
                    {
                        associated_declaration_for_containing_initializer = Some(loc);
                    }
                }
                SyntaxKind::InferType => {
                    if meaning.intersects(SymbolFlags::TYPE_PARAMETER) {
                        let Some(data) = self.record_of(loc).as_infer_type() else {
                            unreachable!("kind implies payload");
                        };
                        if let Some(type_parameter) = data.type_parameter {
                            let Some(tp) = self.record_of(type_parameter).as_type_parameter()
                            else {
                                unreachable!("TypeParameter kind implies payload");
                            };
                            if let Some(tp_name) = tp.name {
                                if self.identifier_name_of(tp_name) == Some(name) {
                                    result = self.binder.node_symbol(type_parameter);
                                    if result.is_some() {
                                        break 'walk;
                                    }
                                }
                            }
                        }
                    }
                }
                SyntaxKind::ExportSpecifier => {
                    let Some(data) = self.record_of(loc).as_export_specifier() else {
                        unreachable!("kind implies payload");
                    };
                    // Re-exports (`export { a as b } from "m"`) resolve
                    // the property name in the TARGET module, not here.
                    if last_location.is_some()
                        && last_location == data.property_name
                        && self.export_declaration_of_specifier_has_module_specifier(loc)
                    {
                        if let Some(hop) = self
                            .parent_of(loc)
                            .and_then(|named| self.parent_of(named))
                            .and_then(|declaration| self.parent_of(declaration))
                        {
                            location = self.advance_walk(
                                &mut last_location,
                                &mut last_self_reference_location,
                                hop,
                                self.kind_of(hop),
                            );
                            continue 'walk;
                        }
                    }
                }
                _ => {}
            }
            location = self.advance_walk(
                &mut last_location,
                &mut last_self_reference_location,
                loc,
                kind,
            );
        }

        // tsc 19767-19769: `result.isReferenced |= meaning` for uses
        // outside the self-reference location — BEFORE the globals
        // fallback, so a globals-only hit is never marked.
        if is_use {
            if let Some(found) = result {
                let is_self_reference = last_self_reference_location
                    .is_some_and(|loc| self.binder.node_symbol(loc) == Some(found));
                if !is_self_reference {
                    self.links
                        .add_symbol_reference_meaning(self.speculation_depth, found, meaning);
                }
            }
        }

        // tsgo resolves a CommonJS file's `exports` only through the local the
        // binder declares (declareCommonJSVariable); there is no fallback to
        // the file symbol.
        if result.is_none() && !exclude_globals {
            let input = LookupInput::new(Some(&*self.globals), name, suggestion);
            result = self.lookup_probe(input, name, meaning, true)?;
        }
        // tsgo binder/nameresolver.go:330-336: in a JavaScript file the
        // callee `require` of a require call resolves to the synthetic
        // require symbol (typed `any`) when nothing else declares it.
        if result.is_none() {
            if let Some(original) = original_location {
                if self.is_in_js_file(original)
                    && self
                        .parent_of(original)
                        .is_some_and(|parent| self.is_require_call(parent, false))
                {
                    return Ok(Some(self.require_symbol));
                }
            }
        }

        if let Some(message) = name_not_found_message {
            if let Some(property) = property_with_invalid_initializer {
                if self.check_and_report_error_for_invalid_initializer(
                    original_location,
                    name,
                    property,
                    result,
                ) {
                    return Ok(None);
                }
            }
            match result {
                None => self.report_unresolved_name(original_location, name, meaning, message),
                Some(found) => {
                    self.on_successfully_resolved_symbol(
                        original_location,
                        found,
                        meaning,
                        last_location,
                        associated_declaration_for_containing_initializer,
                        within_deferred_context,
                    )?;
                }
            }
        }
        Ok(result)
    }

    /// Construct the selected missing-name diagnostic only after the
    /// scope/global probes and invalid-initializer check have finished.
    #[cold]
    #[inline(never)]
    fn report_unresolved_name(
        &mut self,
        original_location: Option<NodeId>,
        name: EscapedName,
        meaning: SymbolFlags,
        message: NameNotFoundMessage,
    ) {
        let message = match message {
            NameNotFoundMessage::Message(message) => message,
            NameNotFoundMessage::ForName(node) => self.cannot_find_name_diagnostic_for_name(node),
        };
        self.on_failed_to_resolve_symbol(original_location, name, meaning, message)
    }

    #[inline]
    fn advance_walk(
        &self,
        last_location: &mut Option<NodeId>,
        last_self_reference_location: &mut Option<NodeId>,
        loc: NodeId,
        kind: SyntaxKind,
    ) -> Option<NodeId> {
        let previous = *last_location;
        if self.is_self_reference_location(loc, kind, previous) {
            *last_self_reference_location = Some(loc);
        }
        *last_location = Some(loc);
        match kind {
            SyntaxKind::JSDocTemplateTag
            | SyntaxKind::JSDocParameterTag
            | SyntaxKind::JSDocReturnTag
            | SyntaxKind::JSDoc => self.advance_jsdoc_walk(last_location, previous, loc),
            _ => self.parent_of(loc),
        }
    }

    /// Hosted JSDoc scope transitions of the same walk, including the
    /// overload host's replacement of `last_location`.
    #[cold]
    #[inline(never)]
    fn advance_jsdoc_walk(
        &self,
        last_location: &mut Option<NodeId>,
        previous: Option<NodeId>,
        loc: NodeId,
    ) -> Option<NodeId> {
        match self.kind_of(loc) {
            SyntaxKind::JSDocTemplateTag => self
                .effective_container_for_jsdoc_template_tag(loc)
                .or_else(|| self.parent_of(loc)),
            // A hosted `@param`/`@return` type is reparsed into the function
            // it annotates (tsgo reparses JSDoc in JavaScript files only); one
            // inside a `@callback` or `@overload` signature stays in that
            // signature.
            SyntaxKind::JSDocParameterTag | SyntaxKind::JSDocReturnTag
                if self.is_in_js_file(loc) =>
            {
                self.parent_of(loc)
                    .filter(|&parent| self.kind_of(parent) == SyntaxKind::JSDoc)
                    .and_then(|document| self.parent_of(document))
                    .and_then(|host| {
                        tsc_binder::hosted::function_like_host(
                            self.binder.source_of_node(host),
                            host,
                        )
                    })
                    .or_else(|| self.parent_of(loc))
            }
            // A name in an `@overload` reaches its comment (the comment's
            // `@template`s live in a table of the comment) and then the host's
            // container: tsgo reparses the overload into a declaration beside
            // its host (reparser.go:138-142), so the host's own locals are
            // never seen. The host stands in for the reparsed overload as the
            // last location (it carries the modifiers the overload copies).
            SyntaxKind::JSDoc
                if self.is_in_js_file(loc)
                    && previous
                        .is_some_and(|tag| self.kind_of(tag) == SyntaxKind::JSDocOverloadTag) =>
            {
                match previous.and_then(|tag| {
                    tsc_binder::hosted::reparsed_overload_host(&tsc_syntax::Published, tag)
                }) {
                    Some(host) => {
                        *last_location = Some(host);
                        self.parent_of(host)
                    }
                    None => self.parent_of(loc),
                }
            }
            _ => self.parent_of(loc),
        }
    }

    /// The node whose parent is the statement list tsgo's reparser places a
    /// `@typedef`, `@callback` or `@import` of `host`'s JSDoc in: the nearest
    /// source file, block or module block containing `host`.
    /// The namespaces tsgo's reparse wraps a namespaced typedef or callback
    /// with a type in, innermost first.
    fn jsdoc_alias_namespaces(&self, tag: NodeId) -> Vec<NodeId> {
        let (full_name, type_expression) = match self.data_of(tag) {
            NodeData::JSDocTypedefTag(data) => (data.full_name, data.type_expression),
            NodeData::JSDocCallbackTag(data) => (data.full_name, data.type_expression),
            _ => return Vec::new(),
        };
        let mut namespaces = Vec::new();
        let mut current = full_name.filter(|_| type_expression.is_some());
        while let Some(node) = current {
            let Some(data) = self.record_of(node).as_module_declaration() else {
                break;
            };
            namespaces.push(node);
            current = data.body;
        }
        namespaces.reverse();
        namespaces
    }

    pub(crate) fn reparsed_statement_position(&self, host: NodeId) -> NodeId {
        let mut node = host;
        while let Some(parent) = self.parent_of(node) {
            if matches!(
                self.kind_of(parent),
                SyntaxKind::SourceFile | SyntaxKind::Block | SyntaxKind::ModuleBlock
            ) {
                return node;
            }
            node = parent;
        }
        node
    }

    /// tsc-port: useOuterVariableScopeInParameter @6.0.3
    /// tsc-hash: 0a66813bef44f5421005e88434c0208291c927c87282f05fdecf37e4c199058b
    /// tsc-span: _tsc.js:19804-19849
    fn use_outer_variable_scope_in_parameter(
        &self,
        result: SymbolId,
        location: NodeId,
        last_location: Option<NodeId>,
    ) -> bool {
        let Some(last) = last_location else {
            return false;
        };
        if self.kind_of(last) != SyntaxKind::Parameter {
            return false;
        }
        let source = self.binder.source_of_node(location);
        let Some(body) = body_of(source, location) else {
            return false;
        };
        let Some(value_declaration) = self.binder.symbol(result).value_declaration else {
            return false;
        };
        let body_node = Published.node(body);
        let decl_node = Published.node(value_declaration);
        if !(decl_node.pos >= body_node.pos && decl_node.end <= body_node.end) {
            return false;
        }
        // requiresScopeChange (tsgo binder/nameresolver.go:354-377): any
        // parameter whose emit needs a scope change keeps the parameter
        // scope. The worker walks parameter names and initializers for the
        // downlevel constructs (optional chains and nullish before ES2020,
        // static class fields).
        let parameters = self.parameters_of(location);
        let requires_change = parameters.iter().any(|&parameter| {
            let Some(data) = self.record_of(parameter).as_parameter() else {
                return false;
            };
            data.name
                .is_some_and(|n| self.requires_scope_change_worker(n))
                || data
                    .initializer
                    .is_some_and(|n| self.requires_scope_change_worker(n))
        });
        !requires_change
    }

    fn requires_scope_change_worker(&self, node: NodeId) -> bool {
        let target = self.options.emit_script_target();
        match self.kind_of(node) {
            SyntaxKind::ArrowFunction
            | SyntaxKind::FunctionExpression
            | SyntaxKind::FunctionDeclaration
            | SyntaxKind::Constructor => false,
            SyntaxKind::MethodDeclaration
            | SyntaxKind::GetAccessor
            | SyntaxKind::SetAccessor
            | SyntaxKind::PropertyAssignment => self
                .name_of_node(node)
                .is_some_and(|n| self.requires_scope_change_worker(n)),
            SyntaxKind::PropertyDeclaration => {
                if has_syntactic_modifier(&tsc_syntax::Published, node, ModifierFlags::STATIC) {
                    return !self.options.emit_standard_class_fields();
                }
                self.name_of_node(node)
                    .is_some_and(|n| self.requires_scope_change_worker(n))
            }
            _ => {
                if node_util::is_nullish_coalesce(&Published, node)
                    || node_util::is_optional_chain(&Published, node)
                {
                    return target < ScriptTarget::ES2020;
                }
                if let Some(data) = self.record_of(node).as_binding_element() {
                    if data.dot_dot_dot_token.is_some()
                        && self
                            .parent_of(node)
                            .is_some_and(|p| self.kind_of(p) == SyntaxKind::ObjectBindingPattern)
                    {
                        return target < ScriptTarget::ES2017;
                    }
                }
                if self.is_type_node_kind(self.kind_of(node)) {
                    return false;
                }
                self.child_nodes_of(node)
                    .iter()
                    .any(|&child| self.requires_scope_change_worker(child))
            }
        }
    }

    /// tsc-port: getIsDeferredContext @6.0.3
    /// tsc-hash: 27070614d3f5101b64a27b7dd0c8bb6afbf88e06259b35113ab9adf642d2b5f7
    /// tsc-span: _tsc.js:19850-19861
    fn get_is_deferred_context(
        &self,
        location: NodeId,
        kind: SyntaxKind,
        last_location: Option<NodeId>,
    ) -> bool {
        if kind != SyntaxKind::ArrowFunction && kind != SyntaxKind::FunctionExpression {
            return kind == SyntaxKind::TypeQuery
                || (is_function_like_declaration_kind(kind)
                    || (kind == SyntaxKind::PropertyDeclaration
                        && !self.is_static_node(location)))
                    && (last_location.is_none() || last_location != self.name_of_node(location));
        }
        if last_location.is_some() && last_location == self.name_of_node(location) {
            return false;
        }
        if node_util::asterisk_token_of(&Published, location).is_some()
            || has_syntactic_modifier(&Published, location, ModifierFlags::ASYNC)
        {
            return true;
        }
        get_immediately_invoked_function_expression(&Published, location).is_none()
    }

    /// tsc-port: isSelfReferenceLocation @6.0.3
    /// tsc-hash: 5ad18c433fa49d3ac4b297f5e4590e8e7914461403f401572284d9a9c8e79ded
    /// tsc-span: _tsc.js:19862-19876
    fn is_self_reference_location(
        &self,
        node: NodeId,
        kind: SyntaxKind,
        last_location: Option<NodeId>,
    ) -> bool {
        match kind {
            SyntaxKind::Parameter => {
                last_location.is_some() && last_location == self.name_of_node(node)
            }
            SyntaxKind::FunctionDeclaration
            | SyntaxKind::ClassDeclaration
            | SyntaxKind::InterfaceDeclaration
            | SyntaxKind::EnumDeclaration
            | SyntaxKind::TypeAliasDeclaration
            | SyntaxKind::ModuleDeclaration => true,
            _ => false,
        }
    }

    /// tsc-port: isTypeParameterSymbolDeclaredInContainer @6.0.3
    /// tsc-hash: 784e4b5b0f8c0ac88e84fdeba8c8c81f77fc90280d4c90e9348e5b479ab5b503
    /// tsc-span: _tsc.js:19877-19890
    fn is_type_parameter_symbol_declared_in_container(
        &self,
        symbol: SymbolId,
        container: NodeId,
    ) -> bool {
        self.binder
            .symbol(symbol)
            .declarations()
            .iter()
            .any(|&declaration| {
                if self.kind_of(declaration) != SyntaxKind::TypeParameter {
                    return false;
                }
                let Some(declaration_parent) = self.parent_of(declaration) else {
                    return false;
                };
                // tsgo: a `@template` type parameter's parent is the function
                // or class its reparser hosts the comment's template list on.
                let parent = if self.kind_of(declaration_parent) == SyntaxKind::JSDocTemplateTag {
                    self.effective_container_for_jsdoc_template_tag(declaration_parent)
                } else {
                    Some(declaration_parent)
                };
                if parent != Some(container) {
                    return false;
                }
                !(self.kind_of(declaration_parent) == SyntaxKind::JSDocTemplateTag
                    && self.parent_of(declaration_parent).is_some_and(|document| {
                        matches!(
                            self.data_of(document),
                            NodeData::JSDoc(data)
                                if self.nodes_of(data.tags)
                                    .into_iter()
                                    .any(|tag| self.is_jsdoc_type_alias(tag))
                        )
                    }))
            })
    }

    /// tsc-port: getLocalSymbolForExportDefault @6.0.3
    /// tsc-hash: db0d13354a1e29a6237f541673b56fdd5e3a4e228e358b7fce92b8bcd09258bd
    /// tsc-span: _tsc.js:17195-17198
    pub fn local_symbol_for_export_default(&self, symbol: SymbolId) -> Option<SymbolId> {
        let data = self.binder.symbol(symbol);
        let first = *data.declarations().first()?;
        if !has_syntactic_modifier(&tsc_syntax::Published, first, ModifierFlags::DEFAULT) {
            return None;
        }
        data.declarations().iter().find_map(|&declaration| {
            let binder = self
                .binder
                .file(self.binder.file_index_of_node(declaration));
            binder.node_local_symbol.get(&declaration).copied()
        })
    }

    /// tsc-port: checkAndReportErrorForInvalidInitializer @6.0.3
    /// tsc-hash: 83a792236d78e75da06ed44973e4ce9875dcf7cf07b558b8116cbe7719c3a8a7
    /// tsc-span: _tsc.js:48096-48110
    ///
    /// The checkAndReportErrorForMissingPrefix alternate is a
    /// suggestion-family row (M8). H2.4b admits an explicit
    /// `useDefineForClassFields=false` at ESNext, so this must use the exact
    /// computed emitStandardClassFields predicate rather than target alone.
    fn check_and_report_error_for_invalid_initializer(
        &mut self,
        error_location: Option<NodeId>,
        name: EscapedName,
        property: NodeId,
        result: Option<SymbolId>,
    ) -> bool {
        if self.options.emit_standard_class_fields() {
            return false;
        }
        // 48098: an UNRESOLVED name first probes the missing-prefix
        // alternate (2662/2663) — only a miss falls to the 2301/2844
        // rows; a probe that unwinds suppresses both (FN-safe: this
        // helper has no Err channel).
        if result.is_none() {
            match self.check_and_report_error_for_missing_prefix(error_location, name) {
                Ok(true) | Err(_) => return true,
                Ok(false) => {}
            }
        }
        let Some(data) = self.record_of(property).as_property_declaration() else {
            unreachable!("PropertyDeclaration kind implies payload");
        };
        let in_type = match (error_location, data.r#type) {
            (Some(error_node), Some(type_node)) => {
                let error_pos = self
                    .binder
                    .source_of_node(error_node)
                    .arena
                    .node(error_node)
                    .pos;
                let type_range = Published.node(type_node);
                type_range.pos <= error_pos && error_pos <= type_range.end
            }
            _ => false,
        };
        let message = if in_type {
            &diagnostics::Type_of_instance_member_variable_0_cannot_reference_identifier_1_declared_in_the_constructor
        } else {
            &diagnostics::Initializer_of_instance_member_variable_0_cannot_reference_identifier_1_declared_in_the_constructor
        };
        let property_name = data
            .name
            .map(|n| {
                node_util::declaration_name_to_string(self.binder.source_of_node(property), Some(n))
            })
            .unwrap_or_default();
        self.error_at_js(
            error_location,
            message,
            &[
                (&property_name).into(),
                tsc_binder::unescape_leading_underscores(name),
            ],
        );
        true
    }

    /// tsc-port: isUncheckedJSSuggestion @6.0.3
    /// tsc-hash: f77f37511d0a62ad1d4853cc1874d267075f8b5965fd3a52399e704cfed3f61b
    /// tsc-span: _tsc.js:75323-75338
    pub(crate) fn is_unchecked_js_suggestion(
        &self,
        node: Option<NodeId>,
        suggestion: Option<SymbolId>,
        exclude_classes: bool,
    ) -> bool {
        let Some(node) = node else {
            return false;
        };
        let source = self.binder.source_of_node(node);
        if !crate::is_plain_js_file(
            source.is_source_file_js(),
            source.check_directive(),
            self.options,
        ) {
            return false;
        }

        let Some(suggestion_id) = suggestion else {
            return true;
        };
        let suggestion = self.binder.symbol(suggestion_id);
        let declaration_file = suggestion
            .declarations()
            .first()
            .map(|&declaration| self.binder.source_of_node(declaration));
        if declaration_file.is_some_and(|declaration_file| {
            source.root != declaration_file.root
                && !self
                    .binder
                    .is_external_or_common_js_module_of_node(declaration_file.root)
        }) {
            return false;
        }

        let suggestion_has_no_extends_or_decorators = match suggestion.value_declaration {
            None => true,
            Some(declaration) => match self.data_of(declaration) {
                NodeData::ClassDeclaration(data) => {
                    !self.nodes_of(data.heritage_clauses).is_empty()
                        || self.class_has_decorator(declaration)
                }
                NodeData::ClassExpression(data) => {
                    !self.nodes_of(data.heritage_clauses).is_empty()
                        || self.class_has_decorator(declaration)
                }
                _ => true,
            },
        };
        if exclude_classes
            && suggestion.flags.intersects(SymbolFlags::CLASS)
            && suggestion_has_no_extends_or_decorators
        {
            return false;
        }
        if exclude_classes
            && matches!(
                self.data_of(node),
                NodeData::PropertyAccessExpression(data)
                    if data.expression.is_some_and(|expression| {
                        self.kind_of(expression) == SyntaxKind::ThisKeyword
                    })
            )
            && suggestion_has_no_extends_or_decorators
        {
            return false;
        }
        true
    }

    fn class_has_decorator(&self, declaration: NodeId) -> bool {
        self.modifier_flags_of(node_util::modifiers_of(&Published, declaration))
            .intersects(ModifierFlags::DECORATOR)
    }

    /// tsc-port: onFailedToResolveSymbol @6.0.3 (PARTIAL)
    /// tsc-hash: 26a00d2e7d55d3d390e91be33ad3fa83b5e644a07fd724974bd352b3133829c5
    /// tsc-span: _tsc.js:48111-48155
    ///
    /// Plain-form slice per the M4 5.1 doc, widened at 5.5a with the
    /// two chain members expression forcing made reachable:
    /// checkAndReportErrorForMissingPrefix (2662/2663, full port) and
    /// the keyword-based primitive-name arms (2661/2693 + the heritage
    /// flavors — no symbol exists for `string` et al., so the
    /// all-meanings re-probe gate below cannot stand in for them). The
    /// remaining checkAndReportErrorFor* alternates and the spelling
    /// suggestion stay M8 rows behind the re-probe gate; NB the
    /// name-side 2552 Did-you-mean arm is oracle-unobserved on plain
    /// near-miss fixtures (probed 2026-07-12: cet/cat, greeet/greet,
    /// myVariabel/myVariable all emit plain 2304). tsc defers via
    /// addLazyDiagnostic; emission is eager here and the driver's
    /// final sort canonicalizes order.
    fn on_failed_to_resolve_symbol(
        &mut self,
        error_location: Option<NodeId>,
        name: EscapedName,
        meaning: SymbolFlags,
        message: &'static DiagnosticMessage,
    ) {
        // checkAndReportErrorForMissingPrefix (48220-48249) runs FIRST
        // in tsc's chain. A CheckAbort unwind inside its member
        // probes makes the alternate-vs-plain choice undecidable:
        // suppress the whole report (honest FN).
        match self.check_and_report_error_for_missing_prefix(error_location, name) {
            Ok(true) => return,
            Ok(false) => {}
            Err(_) => return,
        }
        // checkAndReportErrorForExtendingInterface is SECOND (48114
        // chain order): `class C extends I` over a type-only I reports
        // 2689 instead of the plain form. Same Err disposition as the
        // prefix probe.
        if let Some(error_location) = error_location {
            match self.check_and_report_error_for_extending_interface(error_location) {
                Ok(true) => return,
                Ok(false) => {}
                Err(_) => return,
            }
        }
        // The primitive-name slice of the chain (isPrimitiveTypeName
        // 48334): checkAndReportErrorForExportingPrimitiveType (48337)
        // + checkAndReportErrorForUsingTypeAsValue's keyword arm
        // (48344-48362). The interleaved ExtendingInterface /
        // UsingTypeAsNamespace members and UsingTypeAsValue's symbol
        // arm never fire for these names (nothing resolves under any
        // meaning), so the slice is exact.
        if meaning.intersects(SymbolFlags::VALUE) && is_primitive_type_name(name.as_js()) {
            if let Some(error_location) = error_location {
                self.report_primitive_type_name_used_as_value(error_location, name);
                return;
            }
        }
        if let Some(error_location) = error_location {
            match self.check_and_report_error_for_using_type_as_namespace(
                error_location,
                name,
                meaning,
            ) {
                Ok(true) => return,
                Ok(false) => {}
                Err(_) => return,
            }
            match self.check_and_report_error_for_using_namespace_as_type_or_value(
                error_location,
                name,
                meaning,
            ) {
                Ok(true) => return,
                Ok(false) => {}
                Err(_) => return,
            }
            match self.check_and_report_error_for_using_type_as_value(error_location, name, meaning)
            {
                Ok(true) => return,
                Ok(false) => {}
                Err(_) => return,
            }
        }
        // checkAndReportErrorForUsingValueAsType is the final alternate
        // in tsc's chain. A name that resolves only in the value-only
        // meaning reports 2749 instead of the plain missing-type
        // diagnostic. Namespace-bearing values remain valid type
        // qualification roots and are deliberately excluded.
        if let Some(error_location) = error_location {
            match self.check_and_report_error_for_using_value_as_type(error_location, name, meaning)
            {
                Ok(true) => return,
                Ok(false) => {}
                Err(_) => return,
            }
        }
        // The alternate ladder above now owns typed symbols that exist
        // under a different meaning. Falling through is tsc's ordinary
        // missing-name/namespace tail even when an unrelated-meaning
        // symbol exists (for example `import v = V` where V is a
        // value), in JavaScript too: tsgo (TypeScript 7.1) reports a
        // variable used as a namespace (TS2503) like TypeScript.
        // The remaining JavaScript-only unresolved-name exemption is the
        // implicit `require`. JSDoc aliases are ordinary binder symbols,
        // and the root of a prototype assignment (`C.prototype.m = …`) is
        // an ordinary name in tsgo: tsc 6.0's binder declared it.
        if name == "require" && error_location.is_some_and(|location| self.is_in_js_file(location))
        {
            return;
        }
        // getSuggestedLibForNonExistentName is static lib metadata, so
        // the 2583/2584-family lib arm is exact; the spelling branch
        // follows (tsgo has no suggestion budget).
        let display: JsString = error_location
            .filter(|&location| {
                self.kind_of(location) == SyntaxKind::Identifier
                    && self.identifier_name_of(location) == Some(name)
            })
            .map(|location| {
                node_util::declaration_name_to_string(
                    self.binder.source_of_node(location),
                    Some(location),
                )
                .into()
            })
            .unwrap_or_else(|| tsc_binder::unescape_leading_underscores(name).to_owned());
        let suggested_lib = get_suggested_lib_for_non_existent_name(name);
        if let Some(lib) = suggested_lib {
            self.error_at_js(error_location, message, &[display.as_js(), lib.into()]);
        } else {
            // tsgo has no suggestion budget (tsc 6.0 stopped after ten
            // did-you-mean suggestions per checker). A CheckAbort unwind
            // makes plain-vs-suggested undecidable — skip the report (the
            // failure-band discipline above).
            let mut suggestion: Option<SymbolId> =
                match self.resolve_name_for_symbol_suggestion(error_location, name, meaning) {
                    Ok(suggestion) => suggestion,
                    Err(_) => return,
                };
            // The isGlobalScopeAugmentationDeclaration filter
            // (48126-48129) — LIVE since 5.8d retired the
            // global-augmentation failure gate: a `declare global`
            // container symbol never suggests.
            if let Some(candidate) = suggestion {
                let is_global_scope_augmentation_declaration = self
                    .binder
                    .symbol(candidate)
                    .value_declaration
                    .is_some_and(|declaration| {
                        node_util::is_ambient_module(&Published, declaration)
                            && node_util::is_global_scope_augmentation(&Published, declaration)
                    });
                if is_global_scope_augmentation_declaration {
                    suggestion = None;
                }
            }
            if let Some(suggested) = suggestion {
                let suggestion_name = self.symbol_display_name(suggested);
                // Namespace meaning selects the 2833 flavor; plain
                // unchecked JS uses the suggestion-category 2570
                // flavor where checked JS/TS uses 2552.
                let is_unchecked_js =
                    self.is_unchecked_js_suggestion(error_location, Some(suggested), false);
                let did_you_mean = if meaning == SymbolFlags::NAMESPACE {
                    &diagnostics::Cannot_find_namespace_0_Did_you_mean_1
                } else if is_unchecked_js {
                    &diagnostics::Could_not_find_name_0_Did_you_mean_1
                } else {
                    &diagnostics::Cannot_find_name_0_Did_you_mean_1
                };
                let mut diagnostic = self.diagnostic_for_node_or_compiler(
                    error_location,
                    did_you_mean,
                    &[display.as_js(), suggestion_name.as_js()],
                );
                if is_unchecked_js {
                    diagnostic.message.category = DiagnosticCategory::Suggestion;
                }
                // tsgo adds the related row before `addErrorOrSuggestion`,
                // so an unchecked-JS suggestion has it too.
                if let Some(value_declaration) = self.binder.symbol(suggested).value_declaration {
                    diagnostic.related.push(self.related_info_for_node_js(
                        value_declaration,
                        &diagnostics::_0_is_declared_here,
                        &[suggestion_name.as_js()],
                    ));
                }
                self.push_error_diagnostic(diagnostic);
            }

            if suggestion.is_none() {
                self.error_at_js(error_location, message, &[display.as_js()]);
            }
        }
    }

    /// tsc-port: checkAndReportErrorForUsingTypeAsNamespace @6.0.3
    /// tsc-hash: 369552ff361606da3e4a270b246db042db3a5d20aac49b4c0302d3a227ac56d8
    /// tsc-span: _tsc.js:48282-48315
    fn check_and_report_error_for_using_type_as_namespace(
        &mut self,
        error_location: NodeId,
        name: EscapedName,
        meaning: SymbolFlags,
    ) -> CheckResult<bool> {
        // tsgo (TypeScript 7.1) compares with the Namespace meaning alone;
        // tsc 6.0 added Value in JavaScript files.
        let namespace_meaning = SymbolFlags::NAMESPACE;
        if meaning != namespace_meaning {
            return Ok(false);
        }
        let type_only =
            SymbolFlags::from_bits(SymbolFlags::TYPE.bits() & !namespace_meaning.bits());
        let symbol =
            self.resolve_name(Some(error_location), name, type_only, None, false, false)?;
        let symbol = self.resolve_symbol_ex(symbol, false)?;
        let Some(symbol) = symbol else {
            return Ok(false);
        };
        let display = tsc_binder::unescape_leading_underscores(name);
        let mut reported = false;
        if let Some(parent) = self.parent_of(error_location) {
            if let Some(data) = self.record_of(parent).as_qualified_name() {
                if data.left == Some(error_location) {
                    if let Some(right) = data.right {
                        if let Some(property_name) =
                            self.identifier_text_of(right).map(str::to_owned)
                        {
                            let declared = self.get_declared_type_of_symbol(symbol)?;
                            if self
                                .get_property_of_type_full(declared, &property_name)?
                                .is_some()
                            {
                                self.error_at_js(
                                    Some(parent),
                                    &diagnostics::Cannot_access_0_1_because_0_is_a_type_but_not_a_namespace_Did_you_mean_to_retrieve_the_type_of_the_property_1_in_0_with_0_1,
                                    &[display, (&property_name).into()],
                                );
                                reported = true;
                            }
                        }
                    }
                }
            }
        }
        if !reported {
            self.error_at_js(
                Some(error_location),
                &diagnostics::_0_only_refers_to_a_type_but_is_being_used_as_a_namespace_here,
                &[display],
            );
        }
        Ok(true)
    }

    /// tsc-port: checkAndReportErrorForUsingNamespaceAsTypeOrValue @6.0.3
    /// tsc-hash: 8e92afc3394351510ffdd3494015a3467fc26145c2f6015bc451387fc58f7a12
    /// tsc-span: _tsc.js:48412-48447
    fn check_and_report_error_for_using_namespace_as_type_or_value(
        &mut self,
        error_location: NodeId,
        name: EscapedName,
        meaning: SymbolFlags,
    ) -> CheckResult<bool> {
        let value_only =
            SymbolFlags::from_bits(SymbolFlags::VALUE.bits() & !SymbolFlags::TYPE.bits());
        let type_only =
            SymbolFlags::from_bits(SymbolFlags::TYPE.bits() & !SymbolFlags::VALUE.bits());
        let (lookup_meaning, message) = if meaning.intersects(value_only) {
            (
                SymbolFlags::NAMESPACE_MODULE,
                &diagnostics::Cannot_use_namespace_0_as_a_value,
            )
        } else if meaning.intersects(type_only) {
            (
                SymbolFlags::MODULE,
                &diagnostics::Cannot_use_namespace_0_as_a_type,
            )
        } else {
            return Ok(false);
        };
        let symbol = self.resolve_name(
            Some(error_location),
            name,
            lookup_meaning,
            None,
            false,
            false,
        )?;
        if self.resolve_symbol_ex(symbol, false)?.is_none() {
            return Ok(false);
        }
        // tsgo (checker.go:1686-1690): `export = ns` may reference a
        // namespace; checkExportAssignment decides whether that is an error.
        if lookup_meaning == SymbolFlags::NAMESPACE_MODULE
            && self.is_export_assignment_expression_name(error_location)
        {
            return Ok(true);
        }
        let display = tsc_binder::unescape_leading_underscores(name);
        self.error_at_js(Some(error_location), message, &[display]);
        Ok(true)
    }

    /// tsgo: isExportAssignmentExpressionName (checker/utilities.go:139-152)
    ///
    /// Whether `node` is (the root entity name of) the expression of an
    /// `export =` or `export default` assignment.
    fn is_export_assignment_expression_name(&self, node: NodeId) -> bool {
        let mut current = node;
        while let Some(parent) = self.parent_of(current) {
            if !matches!(
                self.kind_of(parent),
                SyntaxKind::PropertyAccessExpression | SyntaxKind::QualifiedName
            ) {
                break;
            }
            current = parent;
        }
        self.parent_of(current).is_some_and(|parent| {
            matches!(self.data_of(parent), NodeData::ExportAssignment(data) if data.expression == Some(current))
        })
    }

    /// tsc-port: checkAndReportErrorForUsingTypeAsValue @6.0.3
    /// tsc-hash: 707908002b66e08db226aaa2a289d7a671dd2176022f0ec6ff5f22da16bd406a
    /// tsc-span: _tsc.js:48344-48386
    ///
    /// The primitive-name arm is implemented by
    /// report_primitive_type_name_used_as_value immediately before
    /// this symbol arm in the caller.
    fn check_and_report_error_for_using_type_as_value(
        &mut self,
        error_location: NodeId,
        name: EscapedName,
        meaning: SymbolFlags,
    ) -> CheckResult<bool> {
        if !meaning.intersects(SymbolFlags::VALUE) {
            return Ok(false);
        }
        let type_only =
            SymbolFlags::from_bits(SymbolFlags::TYPE.bits() & !SymbolFlags::VALUE.bits());
        let symbol =
            self.resolve_name(Some(error_location), name, type_only, None, false, false)?;
        let symbol = self.resolve_symbol_ex(symbol, false)?;
        let Some(symbol) = symbol else {
            return Ok(false);
        };
        if self
            .get_symbol_flags_of(symbol)?
            .intersects(SymbolFlags::VALUE)
        {
            return Ok(false);
        }
        // tsgo (checker.go:1726-1730): `export = SomeType` may reference a
        // type-only name; checkExportAssignment decides whether that is an
        // error.
        if self.is_export_assignment_expression_name(error_location) {
            return Ok(true);
        }
        let display = tsc_binder::unescape_leading_underscores(name);
        if is_es2015_or_later_constructor_name(name.as_js()) {
            self.error_at_js(
                Some(error_location),
                &diagnostics::_0_only_refers_to_a_type_but_is_being_used_as_a_value_here_Do_you_need_to_change_your_target_library_Try_changing_the_lib_compiler_option_to_es2015_or_later,
                &[display],
            );
        } else if self.maybe_mapped_type_for_value_error(error_location, symbol)? {
            let replacement = if display == "K" { "P" } else { "K" };
            self.error_at_js(
                Some(error_location),
                &diagnostics::_0_only_refers_to_a_type_but_is_being_used_as_a_value_here_Did_you_mean_to_use_1_in_0,
                &[display, replacement.into()],
            );
        } else {
            self.error_at_js(
                Some(error_location),
                &diagnostics::_0_only_refers_to_a_type_but_is_being_used_as_a_value_here,
                &[display],
            );
        }
        Ok(true)
    }

    /// tsc-port: maybeMappedType @6.0.3
    /// tsc-hash: f9721e06b1e4eca553aa6d59a0dd9b6969398abd308f2d7efb4d3761c4d0a898
    /// tsc-span: _tsc.js:48387-48399
    fn maybe_mapped_type_for_value_error(
        &mut self,
        node: NodeId,
        symbol: SymbolId,
    ) -> CheckResult<bool> {
        let mut current = self.parent_of(node);
        let container = loop {
            let Some(candidate) = current else {
                break None;
            };
            match self.kind_of(candidate) {
                SyntaxKind::ComputedPropertyName | SyntaxKind::PropertySignature => {
                    current = self.parent_of(candidate);
                }
                SyntaxKind::TypeLiteral => break Some(candidate),
                _ => break None,
            }
        };
        let Some(container) = container else {
            return Ok(false);
        };
        let members = match self.data_of(container) {
            NodeData::TypeLiteral(data) => data.members,
            _ => None,
        };
        if self.nodes_of(members).len() != 1 {
            return Ok(false);
        }
        let ty = self.get_declared_type_of_symbol(symbol)?;
        if !self.tables.flags_of(ty).intersects(TypeFlags::UNION) {
            return Ok(false);
        }
        let constituents = match &self.tables.type_of(ty).data {
            tsc_types::TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
            _ => unreachable!("union flag implies union data"),
        };
        for constituent in constituents {
            if !self.is_type_assignable_to_kind(
                constituent,
                TypeFlags::STRING_OR_NUMBER_LITERAL,
                true,
            )? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// tsc-port: checkAndReportErrorForUsingValueAsType @6.0.3
    /// tsc-hash: 0e523a9d04c65234f9615c68bb47989bffc9d7b5379f68d822bb396529d149e5
    /// tsc-span: _tsc.js:48316-48333
    fn check_and_report_error_for_using_value_as_type(
        &mut self,
        error_location: NodeId,
        name: EscapedName,
        meaning: SymbolFlags,
    ) -> CheckResult<bool> {
        let non_namespace_type =
            SymbolFlags::from_bits(SymbolFlags::TYPE.bits() & !SymbolFlags::NAMESPACE.bits());
        if !meaning.intersects(non_namespace_type) {
            return Ok(false);
        }
        let value_only =
            SymbolFlags::from_bits(SymbolFlags::VALUE.bits() & !SymbolFlags::TYPE.bits());
        let symbol =
            self.resolve_name(Some(error_location), name, value_only, None, false, false)?;
        let symbol = self.resolve_symbol_ex(symbol, false)?;
        let Some(symbol) = symbol else {
            return Ok(false);
        };
        if self
            .binder
            .symbol(symbol)
            .flags
            .intersects(SymbolFlags::NAMESPACE)
        {
            return Ok(false);
        }
        let display = tsc_binder::unescape_leading_underscores(name);
        self.error_at_js(
            Some(error_location),
            &diagnostics::_0_refers_to_a_value_but_is_being_used_as_a_type_here_Did_you_mean_typeof_0,
            &[display],
        );
        Ok(true)
    }

    /// createError: node-anchored when a location exists, compiler-
    /// global otherwise (the locationless bootstrap flavors).
    fn diagnostic_for_node_or_compiler(
        &self,
        location: Option<NodeId>,
        message: &'static DiagnosticMessage,
        args: &[JsStr<'_>],
    ) -> tsc_diagnostics::Diagnostic {
        match location {
            Some(node) => self.diagnostic_for_node_js(node, message, args),
            None => tsc_diagnostics::Diagnostic::new(
                None,
                None,
                None,
                tsc_diagnostics::MessageChain::new_js_parts(message, args),
            ),
        }
    }

    /// tsc-port: checkAndReportErrorForMissingPrefix @6.0.3
    /// tsc-hash: 25a622a6654f76867484ca5da07f19a0eb74567e557d5a04a62422c98036c732
    /// tsc-span: _tsc.js:48220-48249
    ///
    /// The static probe reads the class VALUE side (5.3e) and the
    /// instance probe the declared thisType's apparent members (5.3b)
    /// — both live; nameArg display = unescapeLeadingUnderscores.
    fn check_and_report_error_for_missing_prefix(
        &mut self,
        error_location: Option<NodeId>,
        name: EscapedName,
    ) -> crate::state::CheckResult<bool> {
        let Some(error_location) = error_location else {
            return Ok(false);
        };
        if self.kind_of(error_location) != SyntaxKind::Identifier
            || self.identifier_text_of(error_location).map(JsStr::from) != Some(name.as_js())
            || self.is_type_reference_identifier(error_location)
            || self.is_in_type_query(error_location)
        {
            return Ok(false);
        }
        let container = tsc_binder::node_util::get_this_container(
            &Published,
            error_location,
            /*include_arrow_functions*/ false,
        );
        let Some(container) = container else {
            return Ok(false);
        };
        let mut location = Some(container);
        while let Some(current) = location {
            let parent = self.parent_of(current);
            if let Some(parent) = parent {
                if matches!(
                    self.kind_of(parent),
                    SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
                ) {
                    let Some(class_symbol) = self.node_symbol(parent) else {
                        break;
                    };
                    let class_symbol = self.get_merged_symbol(class_symbol);
                    let constructor_type = self.get_type_of_symbol(class_symbol)?;
                    if self
                        .get_property_of_type_full(constructor_type, name)?
                        .is_some()
                    {
                        let class_name = self.symbol_display_name(class_symbol);
                        self.error_at_js(
                            Some(error_location),
                            &diagnostics::Cannot_find_name_0_Did_you_mean_the_static_member_1_0,
                            &[
                                tsc_binder::unescape_leading_underscores(name),
                                class_name.as_js(),
                            ],
                        );
                        return Ok(true);
                    }
                    if current == container && !self.is_static_node(current) {
                        let declared =
                            self.get_declared_type_of_class_or_interface(class_symbol)?;
                        let this_type = match &self.tables.type_of(declared).data {
                            tsc_types::TypeData::GenericType { this_type, .. } => Some(*this_type),
                            _ => None,
                        };
                        if let Some(this_type) = this_type {
                            if self.get_property_of_type_full(this_type, name)?.is_some() {
                                self.error_at_js(
                                    Some(error_location),
                                    &diagnostics::Cannot_find_name_0_Did_you_mean_the_instance_member_this_0,
                                    &[tsc_binder::unescape_leading_underscores(name)],
                                );
                                return Ok(true);
                            }
                        }
                    }
                }
            }
            location = parent;
        }
        Ok(false)
    }

    /// tsc isTypeReferenceIdentifier (87218).
    pub(crate) fn is_type_reference_identifier(&self, node: NodeId) -> bool {
        let mut node = node;
        while let Some(parent) = self.parent_of(node) {
            if self.kind_of(parent) != SyntaxKind::QualifiedName {
                break;
            }
            node = parent;
        }
        self.parent_of(node)
            .is_some_and(|parent| self.kind_of(parent) == SyntaxKind::TypeReference)
    }

    /// The primitive-name arm of checkAndReportErrorForUsingTypeAsValue
    /// (48344-48362) plus checkAndReportErrorForExportingPrimitiveType
    /// (48337-48343), which precedes it in the chain.
    fn report_primitive_type_name_used_as_value(
        &mut self,
        error_location: NodeId,
        name: EscapedName,
    ) {
        let parent = self.parent_of(error_location);
        if parent.is_some_and(|parent| self.kind_of(parent) == SyntaxKind::ExportSpecifier) {
            self.error_at_js(
                Some(error_location),
                &diagnostics::Cannot_export_0_Only_local_declarations_can_be_exported_from_a_module,
                &[name.as_js()],
            );
            return;
        }
        let grandparent = parent.and_then(|parent| self.parent_of(parent));
        if let Some(grandparent) = grandparent {
            if self.record_of(grandparent).as_heritage_clause().is_some() {
                let heritage_is_extends = self.heritage_clause_is_extends(grandparent);
                let container = self.parent_of(grandparent);
                let container_kind = container.map(|container| self.kind_of(container));
                if container_kind == Some(SyntaxKind::InterfaceDeclaration) && heritage_is_extends {
                    self.error_at_js(
                        Some(error_location),
                        &diagnostics::An_interface_cannot_extend_a_primitive_type_like_0_It_can_only_extend_other_named_object_types,
                        &[tsc_binder::unescape_leading_underscores(name)],
                    );
                    return;
                }
                let container_is_class_like = matches!(
                    container_kind,
                    Some(SyntaxKind::ClassDeclaration) | Some(SyntaxKind::ClassExpression)
                );
                if container_is_class_like && heritage_is_extends {
                    self.error_at_js(
                        Some(error_location),
                        &diagnostics::A_class_cannot_extend_a_primitive_type_like_0_Classes_can_only_extend_constructable_values,
                        &[tsc_binder::unescape_leading_underscores(name)],
                    );
                    return;
                }
                if container_is_class_like && !heritage_is_extends {
                    // ImplementsKeyword is the only other heritage
                    // token.
                    self.error_at_js(
                        Some(error_location),
                        &diagnostics::A_class_cannot_implement_a_primitive_type_like_0_It_can_only_implement_other_named_object_types,
                        &[tsc_binder::unescape_leading_underscores(name)],
                    );
                    return;
                }
            }
        }
        self.error_at_js(
            Some(error_location),
            &diagnostics::_0_only_refers_to_a_type_but_is_being_used_as_a_value_here,
            &[tsc_binder::unescape_leading_underscores(name)],
        );
    }

    /// tsc-port: isValidTypeOnlyAliasUseSite @6.0.3
    /// tsc-hash: 3b58ba6af9dbe593bc4519ffebbef0c9eeea8004014ecc966f9f7287a85f7471
    /// tsc-span: _tsc.js:18991-19024
    pub fn is_valid_type_only_alias_use_site(&self, use_site: NodeId) -> bool {
        if self.node_flags(use_site) & NodeFlags::AMBIENT.bits() != 0
            || self.node_flags(use_site) & NodeFlags::JS_DOC.bits() != 0
            || self.is_in_type_query(use_site)
        {
            return true;
        }

        if self.kind_of(use_site) == SyntaxKind::Identifier {
            let mut current = self.parent_of(use_site);
            while let Some(node) = current {
                match self.kind_of(node) {
                    SyntaxKind::HeritageClause => {
                        let implements = matches!(
                            self.data_of(node),
                            NodeData::HeritageClause(data)
                                if data.token == SyntaxKind::ImplementsKeyword
                        );
                        let interface_extends = self.parent_of(node).is_some_and(|parent| {
                            self.kind_of(parent) == SyntaxKind::InterfaceDeclaration
                        });
                        if implements || interface_extends {
                            return true;
                        }
                        break;
                    }
                    SyntaxKind::PropertyAccessExpression
                    | SyntaxKind::ExpressionWithTypeArguments => {
                        current = self.parent_of(node);
                    }
                    _ => break,
                }
            }
        }

        let mut computed_ancestor = use_site;
        while matches!(
            self.kind_of(computed_ancestor),
            SyntaxKind::Identifier | SyntaxKind::PropertyAccessExpression
        ) {
            let Some(parent) = self.parent_of(computed_ancestor) else {
                break;
            };
            computed_ancestor = parent;
        }
        if self.kind_of(computed_ancestor) == SyntaxKind::ComputedPropertyName {
            if let Some(member) = self.parent_of(computed_ancestor) {
                if has_syntactic_modifier(&tsc_syntax::Published, member, ModifierFlags::ABSTRACT) {
                    return true;
                }
                if self.parent_of(member).is_some_and(|container| {
                    matches!(
                        self.kind_of(container),
                        SyntaxKind::InterfaceDeclaration | SyntaxKind::TypeLiteral
                    )
                }) {
                    return true;
                }
            }
        }

        let shorthand_property_name = self.kind_of(use_site) == SyntaxKind::Identifier
            && self.parent_of(use_site).is_some_and(|parent| {
                matches!(
                    self.data_of(parent),
                    NodeData::ShorthandPropertyAssignment(data) if data.name == Some(use_site)
                )
            });
        !node_util::is_expression_node(&Published, use_site) && !shorthand_property_name
    }

    /// tsc-port: onSuccessfullyResolvedSymbolCallback @6.0.3
    /// tsc-hash: 6211274979d7706fc68ba0495d89289b5d23019693acc5ac2a0bdd82c7949dbb
    /// tsc-span: _tsc.js:48157-48204
    /// d2: d2:7727a05897150ebcee38a45f37636edcf5fcf3863bc5672843cca9ae0f4bc5c9
    ///
    /// Live arms: checkResolvedBlockScopedVariable (2448/2449/2450)
    /// parameter-initializer ordering checks (2372/2373), UMD-global
    /// access (2686), and type-only alias value uses (1361/1362).
    /// addLazyDiagnostic is eager by the checker-wide identity
    /// decision. The isolatedModules tail consumes the actual final scope
    /// of the walk, so an inner value binding never looks like a global hit.
    fn on_successfully_resolved_symbol(
        &mut self,
        error_location: Option<NodeId>,
        result: SymbolId,
        meaning: SymbolFlags,
        last_location: Option<NodeId>,
        associated_declaration: Option<NodeId>,
        within_deferred_context: bool,
    ) -> CheckResult<()> {
        let Some(error_location) = error_location else {
            return Ok(());
        };
        if meaning.intersects(SymbolFlags::BLOCK_SCOPED_VARIABLE)
            || (meaning.intersects(SymbolFlags::CLASS | SymbolFlags::ENUM)
                && meaning.contains(SymbolFlags::VALUE))
        {
            let export_or_local = self.get_export_symbol_of_value_symbol_if_exported(result);
            if self.binder.symbol(export_or_local).flags.intersects(
                SymbolFlags::BLOCK_SCOPED_VARIABLE | SymbolFlags::CLASS | SymbolFlags::ENUM,
            ) {
                // CheckAbort unwinds inside the declared-before-use
                // walk (property/parameter arms 5.5d) drop the TDZ
                // report for that reference — an honest FN; tsc has no
                // failure channel here.
                let _ = self.check_resolved_block_scoped_variable(export_or_local, error_location);
            }
        }
        // tsgo checker.go:1867,1886: only a lookup ending at the
        // external source file can reference a UMD global.
        let is_in_external_module = last_location.is_some_and(|location| {
            self.kind_of(location) == SyntaxKind::SourceFile
                && self
                    .binder
                    .is_external_or_common_js_module_of_node(location)
        });
        if is_in_external_module
            && meaning.contains(SymbolFlags::VALUE)
            && self.node_flags(error_location) & NodeFlags::JS_DOC.bits() == 0
        {
            let merged = self.get_merged_symbol(result);
            let declarations = self.binder.symbol(merged).declaration_list();
            let name = self.binder.symbol(merged).escaped_name;
            let is_umd_global = !declarations.is_empty()
                && declarations.iter().all(|&declaration| {
                    if self.kind_of(declaration) == SyntaxKind::NamespaceExportDeclaration {
                        return true;
                    }
                    if self.kind_of(declaration) != SyntaxKind::SourceFile {
                        return false;
                    }
                    self.binder
                        .node_symbol(declaration)
                        .is_some_and(|file_symbol| {
                            self.binder
                                .symbol(file_symbol)
                                .extras()
                                .global_exports
                                .contains_key(name)
                        })
                });
            if is_umd_global {
                let display = tsc_binder::unescape_leading_underscores(name);
                let mut diagnostic = self.diagnostic_for_node_js(
                    error_location,
                    &diagnostics::_0_refers_to_a_UMD_global_but_the_current_file_is_a_module_Consider_adding_an_import_instead,
                    &[display],
                );
                if self.options.allow_umd_global_access == Some(true) {
                    diagnostic.message.category = DiagnosticCategory::Suggestion;
                }
                self.push_error_diagnostic(diagnostic);
            }
        }
        if let Some(associated_declaration) = associated_declaration
            .filter(|_| !within_deferred_context && meaning.contains(SymbolFlags::VALUE))
        {
            let candidate = self.get_late_bound_symbol(result)?;
            let candidate = self.get_merged_symbol(candidate);
            let associated_symbol = self.get_symbol_of_declaration(associated_declaration)?;
            let associated_name = self
                .name_of_node(associated_declaration)
                .map(|name| {
                    node_util::declaration_name_to_string(
                        self.binder.source_of_node(name),
                        Some(name),
                    )
                })
                .unwrap_or_default();
            if candidate == associated_symbol {
                self.error_at(
                    Some(error_location),
                    &diagnostics::Parameter_0_cannot_reference_itself,
                    &[&associated_name],
                );
            } else {
                let candidate_data = self.binder.symbol(candidate);
                let value_declaration = candidate_data.value_declaration;
                let candidate_name = candidate_data.escaped_name;
                let root = node_util::get_root_declaration(&Published, associated_declaration);
                let root_parent = self.parent_of(root);
                let root_local = root_parent
                    .and_then(|parent| self.binder.locals_of(parent))
                    .cloned()
                    .map(|locals| (locals, candidate_name));
                let declared_after = value_declaration.is_some_and(|declaration| {
                    self.pos_of(declaration) > self.pos_of(associated_declaration)
                });
                if declared_after {
                    if let Some((locals, candidate_name)) = root_local {
                        if self.get_symbol_in_table(&locals, candidate_name, meaning)?
                            == Some(candidate)
                        {
                            let referenced_name = node_util::declaration_name_to_string(
                                self.binder.source_of_node(error_location),
                                Some(error_location),
                            );
                            self.error_at(
                                Some(error_location),
                                &diagnostics::Parameter_0_cannot_reference_identifier_1_declared_after_it,
                                &[&associated_name, &referenced_name],
                            );
                        }
                    }
                }
            }
        }
        let result_flags = self.binder.symbol(result).flags;
        if meaning.intersects(SymbolFlags::VALUE)
            && result_flags.intersects(SymbolFlags::ALIAS)
            && !result_flags.intersects(SymbolFlags::VALUE)
            && !self.is_valid_type_only_alias_use_site(error_location)
        {
            if let Some(type_only_declaration) =
                self.get_type_only_alias_declaration_ex(result, SymbolFlags::VALUE)?
            {
                let exported = matches!(
                    self.kind_of(type_only_declaration),
                    SyntaxKind::ExportSpecifier
                        | SyntaxKind::ExportDeclaration
                        | SyntaxKind::NamespaceExport
                );
                let message = if exported {
                    &diagnostics::_0_cannot_be_used_as_a_value_because_it_was_exported_using_export_type
                } else {
                    &diagnostics::_0_cannot_be_used_as_a_value_because_it_was_imported_using_import_type
                };
                let related_message = if exported {
                    &diagnostics::_0_was_exported_here
                } else {
                    &diagnostics::_0_was_imported_here
                };
                let name = self.binder.symbol(result).escaped_name;
                let display = tsc_binder::unescape_leading_underscores(name);
                let related = self.related_info_for_node_js(
                    type_only_declaration,
                    related_message,
                    &[display],
                );
                self.error_at_with_related_js(
                    Some(error_location),
                    message,
                    &[display],
                    vec![related],
                );
            }
        }
        if self.options.isolated_modules == Some(true) && meaning.contains(SymbolFlags::VALUE) {
            if let Some(source_file) = last_location.filter(|&last| {
                self.kind_of(last) == SyntaxKind::SourceFile
                    && self.binder.is_external_or_common_js_module_of_node(last)
            }) {
                let name = self.binder.symbol(result).escaped_name;
                let globals = Arc::clone(&self.globals);
                if self.get_symbol_in_table(&globals, name, meaning)? == Some(result) {
                    if let Some(locals) = self.binder.locals_of_scope(source_file) {
                        if let Some(non_value) = self.get_symbol_in_table(
                            &locals,
                            name,
                            SymbolFlags::from_bits(!SymbolFlags::VALUE.bits()),
                        )? {
                            let import = self
                                .binder
                                .symbol(non_value)
                                .declarations()
                                .iter()
                                .copied()
                                .find(|&declaration| {
                                    matches!(
                                        self.kind_of(declaration),
                                        SyntaxKind::ImportSpecifier
                                            | SyntaxKind::ImportClause
                                            | SyntaxKind::NamespaceImport
                                            | SyntaxKind::ImportEqualsDeclaration
                                    )
                                });
                            if let Some(import) = import.filter(|&declaration| {
                                !self.is_type_only_import_or_export_declaration(declaration)
                            }) {
                                self.error_at_js(
                                    Some(import),
                                    &diagnostics::Import_0_conflicts_with_global_value_used_in_this_file_so_must_be_declared_with_a_type_only_import_when_isolatedModules_is_enabled,
                                    &[tsc_binder::unescape_leading_underscores(name)],
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// tsc-port: checkResolvedBlockScopedVariable @6.0.3
    /// tsc-hash: d342f112df1bf209ef6fd3dbd51e9d27223e206563f3a0f0af10153c496fef71
    /// tsc-span: _tsc.js:48448-48477
    ///
    /// The ConstEnum tail is gated on getIsolatedModules — the option
    /// is absent from CompilerOptions, so const-enum TDZ uses stay
    /// silent exactly like tsc-without-isolatedModules (no
    /// diagnosticMessage ⇒ no related info either).
    fn check_resolved_block_scoped_variable(
        &mut self,
        result: SymbolId,
        error_location: NodeId,
    ) -> crate::state::CheckResult<()> {
        let flags = self.binder.symbol(result).flags;
        debug_assert!(flags.intersects(
            SymbolFlags::BLOCK_SCOPED_VARIABLE | SymbolFlags::CLASS | SymbolFlags::ENUM
        ));
        if flags.intersects(
            SymbolFlags::FUNCTION | SymbolFlags::FUNCTION_SCOPED_VARIABLE | SymbolFlags::ASSIGNMENT,
        ) && flags.intersects(SymbolFlags::CLASS)
        {
            return Ok(());
        }
        let declarations = self.binder.symbol(result).declaration_list();
        let declaration = declarations.into_iter().find(|&declaration| {
            node_util::is_block_or_catch_scoped(&Published, declaration)
                || matches!(
                    self.kind_of(declaration),
                    SyntaxKind::ClassDeclaration
                        | SyntaxKind::ClassExpression
                        | SyntaxKind::EnumDeclaration
                )
        });
        let declaration = declaration
            .expect("checkResolvedBlockScopedVariable could not find block-scoped declaration");
        if self.node_flags(declaration) & tsc_types::NodeFlags::AMBIENT.bits() != 0 {
            return Ok(());
        }
        if self.is_block_scoped_name_declared_before_use(declaration, error_location)? {
            return Ok(());
        }
        let declaration_source = self.binder.source_of_node(declaration);
        let declaration_name = node_util::declaration_name_to_string(
            declaration_source,
            node_util::get_name_of_declaration(declaration_source, declaration),
        );
        let message = if flags.intersects(SymbolFlags::BLOCK_SCOPED_VARIABLE) {
            Some(&diagnostics::Block_scoped_variable_0_used_before_its_declaration)
        } else if flags.intersects(SymbolFlags::CLASS) {
            Some(&diagnostics::Class_0_used_before_its_declaration)
        } else if flags.intersects(SymbolFlags::REGULAR_ENUM) {
            Some(&diagnostics::Enum_0_used_before_its_declaration)
        } else {
            debug_assert!(flags.intersects(SymbolFlags::CONST_ENUM));
            // getIsolatedModules(compilerOptions) = isolatedModules ||
            // verbatimModuleSyntax (48468-48470; EF7-ENUM-ISOLATED).
            (self.options.isolated_modules == Some(true)
                || self.options.verbatim_module_syntax == Some(true))
            .then_some(&diagnostics::Enum_0_used_before_its_declaration)
        };
        if let Some(message) = message {
            let related = self.create_error(
                Some(declaration),
                &diagnostics::_0_is_declared_here,
                &[&declaration_name],
            );
            self.error_at_with_related(
                Some(error_location),
                message,
                &[&declaration_name],
                vec![tsc_diagnostics::RelatedInfo {
                    file_name: related.file_name,
                    start: related.start,
                    length: related.length,
                    message: related.message,
                }],
            );
        }
        Ok(())
    }

    // ---- resolveEntityName ----

    /// tsrs-native: the dontResolveAlias=false default flavor of
    /// resolve_entity_name_ex (tsc's optional-parameter default).
    pub fn resolve_entity_name(
        &mut self,
        name: NodeId,
        meaning: SymbolFlags,
        ignore_errors: bool,
        location: Option<NodeId>,
    ) -> CheckResult<Option<SymbolId>> {
        self.resolve_entity_name_ex(name, meaning, ignore_errors, location, false)
    }

    /// tsc-port: resolveEntityName @6.0.3
    /// tsc-hash: 0c5ce0e5980d5548db101cd9240b04944dea6e35cde2b0b3416210816fdb85b9
    /// tsc-span: _tsc.js:49292-49393
    ///
    /// Slices, each ledgered: the CJS-require namespace
    /// re-resolution (JS), and the type-not-namespace alternate in the
    /// missing-export path. The qualified-name typeof suggestion, the
    /// module-member spelling suggestion, the type-only alias marking,
    /// and the final resolveAlias hop are LIVE (M4 5.8d).
    pub fn resolve_entity_name_ex(
        &mut self,
        name: NodeId,
        meaning: SymbolFlags,
        ignore_errors: bool,
        location: Option<NodeId>,
        dont_resolve_alias: bool,
    ) -> CheckResult<Option<SymbolId>> {
        if node_util::node_is_missing(&Published, Some(name)) {
            return Ok(None);
        }
        // tsgo resolveQualifiedName (TypeScript 7.1) resolves the left
        // side with the Namespace meaning alone; tsc 6.0 added the Value
        // meaning in JavaScript files.
        let namespace_meaning = SymbolFlags::NAMESPACE;
        let symbol = match self.kind_of(name) {
            SyntaxKind::Identifier => {
                let Some(text) = self.identifier_name_of(name) else {
                    return Ok(None);
                };
                let synthesized = self.node_flags(name) & NodeFlags::SYNTHESIZED.bits() != 0;
                let message = if meaning == namespace_meaning || synthesized {
                    NameNotFoundMessage::Message(&diagnostics::Cannot_find_namespace_0)
                } else {
                    NameNotFoundMessage::ForName(name)
                };
                // tsgo resolveEntityName (TypeScript 7.1) has no second lookup
                // of a JavaScript JSDoc type name from its host function (tsc
                // 6.0 resolveEntityNameFromAssignmentDeclaration): a name the
                // reparsed annotation cannot see is unresolved.
                let symbol = self.resolve_name_full(
                    location.or(Some(name)),
                    text,
                    meaning,
                    (!ignore_errors).then_some(message),
                    /*is_use*/ true,
                    /*exclude_globals*/ false,
                    /*suggestion*/ false,
                    /*from_token*/ false,
                )?;
                let Some(symbol) = symbol else {
                    return Ok(None);
                };
                self.get_merged_symbol(symbol)
            }
            SyntaxKind::QualifiedName | SyntaxKind::PropertyAccessExpression => {
                let (left, right) = match self.data_of(name) {
                    NodeData::QualifiedName(data) => (data.left, data.right),
                    NodeData::PropertyAccessExpression(data) => (data.expression, data.name),
                    _ => unreachable!("kind implies payload"),
                };
                let (Some(left), Some(right)) = (left, right) else {
                    return Ok(None);
                };
                let namespace = self.resolve_entity_name_ex(
                    left,
                    namespace_meaning,
                    ignore_errors,
                    location,
                    /*dont_resolve_alias*/ false,
                )?;
                let Some(namespace) = namespace else {
                    return Ok(None);
                };
                if node_util::node_is_missing(&Published, Some(right)) {
                    return Ok(None);
                }
                if namespace == self.unknown_symbol {
                    return Ok(Some(namespace));
                }
                let Some(right_text) = self.identifier_text_of(right).map(str::to_owned) else {
                    return Ok(None);
                };
                // getExportsOfSymbol's globalThis special case (47710):
                // globalThisSymbol's exports ARE the merged globals
                // table (initializeTypeChecker 46492 aliases them).
                let exports = if namespace == self.global_this_symbol {
                    Arc::clone(&self.globals)
                } else {
                    self.get_exports_of_symbol(namespace)?
                };
                let mut symbol = self
                    .get_symbol_in_table(&exports, &right_text, meaning)?
                    .map(|s| self.get_merged_symbol(s));
                if symbol.is_none()
                    && self
                        .binder
                        .symbol(namespace)
                        .flags
                        .intersects(SymbolFlags::ALIAS)
                {
                    let resolved_namespace = self.resolve_alias(namespace)?;
                    let alias_exports = if resolved_namespace == self.global_this_symbol {
                        Arc::clone(&self.globals)
                    } else {
                        self.get_exports_of_symbol(resolved_namespace)?
                    };
                    symbol = self
                        .get_symbol_in_table(&alias_exports, &right_text, meaning)?
                        .map(|s| self.get_merged_symbol(s));
                }
                let Some(symbol) = symbol else {
                    if !ignore_errors {
                        let namespace_name = self.get_fully_qualified_name(namespace);
                        let declaration_name = node_util::declaration_name_to_string(
                            self.binder.source_of_node(right),
                            Some(right),
                        );
                        let suggestion =
                            self.get_suggested_symbol_for_nonexistent_module(right, namespace)?;
                        if let Some(suggestion) = suggestion {
                            let suggestion_name = self.symbol_display_name(suggestion);
                            self.error_at_js(
                                Some(right),
                                &diagnostics::_0_has_no_exported_member_named_1_Did_you_mean_2,
                                &[
                                    (&namespace_name).into(),
                                    (&declaration_name).into(),
                                    suggestion_name.as_js(),
                                ],
                            );
                            return Ok(None);
                        }
                        // The qualified-name typeof alternate
                        // (49353-49364) is a value-property traversal,
                        // not a second entity-name/export lookup. That
                        // distinction is observable for chains such as
                        // `Color.Red.toString`: `toString` belongs to the
                        // enum member's value type rather than to the enum
                        // member symbol's exports.
                        let containing = match self.kind_of(name) {
                            SyntaxKind::QualifiedName => {
                                let mut containing = name;
                                while let Some(parent) = self.parent_of(containing) {
                                    let NodeData::QualifiedName(parent_data) = self.data_of(parent)
                                    else {
                                        break;
                                    };
                                    if parent_data.left != Some(containing) {
                                        break;
                                    }
                                    containing = parent;
                                }
                                Some(containing)
                            }
                            SyntaxKind::PropertyAccessExpression => {
                                self.type_heritage_qualified_name_root(name)
                            }
                            _ => None,
                        };
                        let in_typeof_expression = containing.is_some_and(|containing| {
                            self.parent_of(containing).is_some_and(|parent| {
                                self.kind_of(parent) == SyntaxKind::TypeOfExpression
                            })
                        });
                        let can_suggest_typeof = if meaning.intersects(SymbolFlags::TYPE)
                            && !in_typeof_expression
                            && self.globals.get("Object").is_some()
                        {
                            match containing {
                                Some(containing) => {
                                    self.try_get_qualified_name_as_value(containing)?.is_some()
                                }
                                None => false,
                            }
                        } else {
                            false
                        };
                        if can_suggest_typeof {
                            let containing = containing.expect("guarded qualified name");
                            let display = self.entity_name_to_string(containing)?;
                            self.error_at(
                                Some(containing),
                                &diagnostics::_0_refers_to_a_value_but_is_being_used_as_a_type_here_Did_you_mean_typeof_0,
                                &[&display],
                            );
                            return Ok(None);
                        }
                        if meaning.intersects(SymbolFlags::NAMESPACE) {
                            if let Some(parent) = self.parent_of(name) {
                                let qualified_parent = match self.data_of(parent) {
                                    NodeData::QualifiedName(parent_data)
                                        if parent_data.left == Some(name) =>
                                    {
                                        Some(parent_data.right)
                                    }
                                    NodeData::PropertyAccessExpression(parent_data)
                                        if parent_data.expression == Some(name)
                                            && self
                                                .type_heritage_qualified_name_root(parent)
                                                .is_some() =>
                                    {
                                        Some(parent_data.name)
                                    }
                                    _ => None,
                                };
                                if let Some(property) = qualified_parent {
                                    {
                                        let exported_type = self
                                            .get_symbol_in_table(
                                                &exports,
                                                &right_text,
                                                SymbolFlags::TYPE,
                                            )?
                                            .map(|symbol| self.get_merged_symbol(symbol));
                                        if let (Some(exported_type), Some(property)) =
                                            (exported_type, property)
                                        {
                                            let symbol_name =
                                                self.symbol_display_name(exported_type);
                                            // tsgo passes `qualified.Right.Text()`
                                            // (checker.go:16199), empty for a
                                            // missing name, where tsc 6.0 wrote
                                            // `(Missing)`.
                                            let property_name = self
                                                .identifier_text_of(property)
                                                .unwrap_or_default()
                                                .to_owned();
                                            self.error_at_js(
                                                Some(property),
                                                &diagnostics::Cannot_access_0_1_because_0_is_a_type_but_not_a_namespace_Did_you_mean_to_retrieve_the_type_of_the_property_1_in_0_with_0_1,
                                                &[symbol_name.as_js(), (&property_name).into()],
                                            );
                                            return Ok(None);
                                        }
                                    }
                                }
                            }
                        }
                        self.error_at_js(
                            Some(right),
                            &diagnostics::Namespace_0_has_no_exported_member_1,
                            &[(&namespace_name).into(), (&declaration_name).into()],
                        );
                    }
                    return Ok(None);
                };
                symbol
            }
            _ => unreachable!("Unknown entity name kind."),
        };
        // The type-only alias marking on entity names (tsgo
        // checker.go:16135-16138; nodeIsSynthesized is always false — no
        // synthesis): only an alias declaration written type-only is marked.
        if matches!(
            self.kind_of(name),
            SyntaxKind::Identifier | SyntaxKind::QualifiedName
        ) && (self
            .binder
            .symbol(symbol)
            .flags
            .intersects(SymbolFlags::ALIAS)
            || self
                .parent_of(name)
                .is_some_and(|parent| self.kind_of(parent) == SyntaxKind::ExportAssignment))
        {
            let alias_declaration = self.get_alias_declaration_from_name(name);
            self.mark_symbol_of_alias_declaration_if_type_only(alias_declaration, None)?;
        }
        // tsgo resolveEntityName (TypeScript 7.1): a symbol with the meaning
        // exists along the alias chain, so resolve until it is found (an
        // `export=` alias merged with promoted type exports is one more hop;
        // tsc 6.0 resolved once).
        let mut symbol = symbol;
        while !dont_resolve_alias
            && !self.binder.symbol(symbol).flags.intersects(meaning)
            && self
                .binder
                .symbol(symbol)
                .flags
                .intersects(SymbolFlags::ALIAS)
        {
            let next = self.resolve_alias(symbol)?;
            if next == symbol {
                break;
            }
            symbol = next;
        }
        Ok(Some(symbol))
    }

    /// tsc-port: tryGetQualifiedNameAsValue @6.0.3
    /// tsc-hash: 16e585859fc851283219148364337b294d658ebb9a6b38c828b8feb8d15daa4c
    /// tsc-span: _tsc.js:49268-49291
    ///
    /// Resolve the root under value meaning, then follow each qualified
    /// segment through the preceding symbol's value type. Entity-name
    /// resolution cannot substitute for this walk because ordinary value
    /// properties are not namespace exports. The chain is walked from its
    /// first identifier (tsgo `ast.GetFirstIdentifier`) through qualified
    /// names or, for the entity name of a type heritage element that tsgo's
    /// parser would have made a qualified name (see
    /// `type_heritage_qualified_name_root`), property accesses.
    fn try_get_qualified_name_as_value(&mut self, node: NodeId) -> CheckResult<Option<SymbolId>> {
        let mut left = node;
        loop {
            let next = match self.data_of(left) {
                NodeData::QualifiedName(data) => data.left,
                NodeData::PropertyAccessExpression(data) => data.expression,
                _ => break,
            };
            let Some(next) = next else {
                return Ok(None);
            };
            left = next;
        }
        let Some(root_name) = self.identifier_text_of(left).map(str::to_owned) else {
            return Ok(None);
        };
        let Some(mut symbol) = self.resolve_name(
            Some(left),
            &root_name,
            SymbolFlags::VALUE,
            None,
            true,
            false,
        )?
        else {
            return Ok(None);
        };

        while let Some(parent) = self.parent_of(left) {
            let (parent_left, right) = match self.data_of(parent) {
                NodeData::QualifiedName(data) => (data.left, data.right),
                NodeData::PropertyAccessExpression(data) => (data.expression, data.name),
                _ => break,
            };
            if parent_left != Some(left) {
                break;
            }
            let Some(right) = right else {
                return Ok(None);
            };
            let Some(property_name) = self.identifier_text_of(right).map(str::to_owned) else {
                return Ok(None);
            };
            let ty = self.get_type_of_symbol(symbol)?;
            let Some(property) = self.get_property_of_type_full(ty, &property_name)? else {
                return Ok(None);
            };
            symbol = property;
            left = parent;
        }
        Ok(Some(symbol))
    }

    /// tsc-port: getCannotFindNameDiagnosticForName @6.0.3
    /// tsc-hash: 734be6af4f9e91c907d939e00c3f811d94394f8be1634532f714c456a345cc6e
    /// tsc-span: _tsc.js:69324-69376
    pub(crate) fn cannot_find_name_diagnostic_for_name(
        &self,
        node: NodeId,
    ) -> &'static DiagnosticMessage {
        let wildcard_types = self.options.uses_wildcard_types();
        let first = self.first_identifier(node);
        let text = self.identifier_text_of(first).unwrap_or_default();
        match text {
            "document" | "console" => &diagnostics::Cannot_find_name_0_Do_you_need_to_change_your_target_library_Try_changing_the_lib_compiler_option_to_include_dom,
            // tsgo drops the "add it to the types field" advice when `types`
            // includes "*" (checker.go:14187-14205).
            "$" if wildcard_types => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_jQuery_Try_npm_i_save_dev_types_jquery,
            "$" => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_jQuery_Try_npm_i_save_dev_types_jquery_and_then_add_jquery_to_the_types_field_in_your_tsconfig,
            "beforeEach" | "describe" | "suite" | "it" | "test" if wildcard_types => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_a_test_runner_Try_npm_i_save_dev_types_jest_or_npm_i_save_dev_types_mocha,
            "beforeEach" | "describe" | "suite" | "it" | "test" => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_a_test_runner_Try_npm_i_save_dev_types_jest_or_npm_i_save_dev_types_mocha_and_then_add_jest_or_mocha_to_the_types_field_in_your_tsconfig,
            "process" | "require" | "Buffer" | "module" | "NodeJS" if wildcard_types => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_node_Try_npm_i_save_dev_types_node,
            "process" | "require" | "Buffer" | "module" | "NodeJS" => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_node_Try_npm_i_save_dev_types_node_and_then_add_node_to_the_types_field_in_your_tsconfig,
            "Bun" if wildcard_types => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_Bun_Try_npm_i_save_dev_types_bun,
            "Bun" => &diagnostics::Cannot_find_name_0_Do_you_need_to_install_type_definitions_for_Bun_Try_npm_i_save_dev_types_bun_and_then_add_bun_to_the_types_field_in_your_tsconfig,
            "Map" | "Set" | "Promise" | "Symbol" | "WeakMap" | "WeakSet" | "Iterator"
            | "AsyncIterator" | "SharedArrayBuffer" | "Atomics" | "AsyncIterable"
            | "AsyncIterableIterator" | "AsyncGenerator" | "AsyncGeneratorFunction" | "BigInt"
            | "Reflect" | "BigInt64Array" | "BigUint64Array" => &diagnostics::Cannot_find_name_0_Do_you_need_to_change_your_target_library_Try_changing_the_lib_compiler_option_to_1_or_later,
            "await" if self
                .parent_of(node)
                .is_some_and(|p| self.kind_of(p) == SyntaxKind::CallExpression) => {
                &diagnostics::Cannot_find_name_0_Did_you_mean_to_write_this_in_an_async_function
            }
            _ => {
                if self
                    .parent_of(node)
                    .is_some_and(|p| self.kind_of(p) == SyntaxKind::ShorthandPropertyAssignment)
                {
                    &diagnostics::No_value_exists_in_scope_for_the_shorthand_property_0_Either_declare_one_or_provide_an_initializer
                } else {
                    &diagnostics::Cannot_find_name_0
                }
            }
        }
    }

    /// tsc-port: getFirstIdentifier @6.0.3
    /// tsc-hash: 7e4c88a83ebe44c7df44adf8d76fc1302c392d22d382068bd0d5f85a7feea3f1
    /// tsc-span: _tsc.js:17131-17144
    pub(crate) fn first_identifier(&self, node: NodeId) -> NodeId {
        let mut current = node;
        loop {
            match self.data_of(current) {
                NodeData::QualifiedName(data) => match data.left {
                    Some(left) => current = left,
                    None => return current,
                },
                NodeData::PropertyAccessExpression(data) => match data.expression {
                    Some(expression) => current = expression,
                    None => return current,
                },
                _ => return current,
            }
        }
    }

    // ---- small structural predicates ----

    /// tsc isConstAssertion: (as/angle-bracket assertion) whose type is
    /// the `const` type reference.
    fn is_const_assertion(&self, node: NodeId) -> bool {
        let type_node = match self.data_of(node) {
            NodeData::AsExpression(data) => data.r#type,
            NodeData::TypeAssertionExpression(data) => data.r#type,
            _ => return None::<()>.is_some(),
        };
        let Some(type_node) = type_node else {
            return false;
        };
        let Some(data) = self.record_of(type_node).as_type_reference() else {
            return false;
        };
        data.type_arguments.is_none()
            && data
                .type_name
                .is_some_and(|n| self.identifier_text_of(n) == Some("const"))
    }

    /// tsrs-native: typed AST projection for tsc's direct
    /// `node.name` property access.
    ///
    /// Inlined: the body is one read of the node's kind and of the slot that
    /// kind names, less than the call that fifty sites paid for it.
    #[inline]
    pub(crate) fn name_of_node(&self, node: NodeId) -> Option<NodeId> {
        node_util::name_field_of(&Published, node)
    }

    /// tsrs-native: typed Identifier/PrivateIdentifier projection for
    /// tsc idText/direct escapedText access.
    /// The escaped name of an Identifier or PrivateIdentifier node.
    pub(crate) fn identifier_name_of(&self, node: NodeId) -> Option<EscapedName> {
        match_record! { self.record_of(node), {
            as_identifier(data) => Some(data.escaped_text),
            as_private_identifier(data) => Some(data.escaped_text),
            _ => None,
        }}
    }

    pub(crate) fn identifier_text_of(&self, node: NodeId) -> Option<&'a str> {
        match_record! { self.record_of(node), {
            as_identifier(data) => Some(data.escaped_text.identifier_text()),
            as_private_identifier(data) => Some(data.escaped_text.identifier_text()),
            _ => None,
        }}
    }

    /// tsc-port: getResolvedSymbol @6.0.3
    /// tsc-hash: a2e483d12e4f94f17a890574405568a03060cad9c38b5df18836ef794ae69532
    /// tsc-span: _tsc.js:69389-69403
    ///
    /// isUse = !isWriteOnlyAccess(node) (accessKind port, expr.rs —
    /// live from 5.5a). Failure caches unknownSymbol (returned as None
    /// here) after the resolveName error path has fired, exactly once
    /// per node.
    #[inline]
    pub fn get_resolved_symbol(&mut self, node: NodeId) -> CheckResult<Option<SymbolId>> {
        if let Some(cached) = self.links.node_symbol(node).resolved() {
            return Ok((cached != self.unknown_symbol).then_some(cached));
        }
        self.resolve_uncached_symbol(node)
    }

    #[inline(never)]
    fn resolve_uncached_symbol(&mut self, node: NodeId) -> CheckResult<Option<SymbolId>> {
        let resolved = if node_util::node_is_missing(&Published, Some(node)) {
            None
        } else {
            let name = self.identifier_name_of(node).unwrap_or_default();
            let is_use = !self.is_write_only_access(node);
            self.resolve_name_full(
                Some(node),
                name,
                SymbolFlags::VALUE | SymbolFlags::EXPORT_VALUE,
                Some(NameNotFoundMessage::ForName(node)),
                is_use,
                /*exclude_globals*/ false,
                /*suggestion*/ false,
                /*from_token*/ false,
            )?
        };
        let cached = resolved.unwrap_or(self.unknown_symbol);
        self.links
            .set_node_resolved_symbol(self.speculation_depth, node, cached);
        Ok(resolved)
    }

    fn is_static_node(&self, node: NodeId) -> bool {
        has_syntactic_modifier(&tsc_syntax::Published, node, ModifierFlags::STATIC)
    }

    /// tsc findConstructorDeclaration: the constructor WITH a body.
    /// tsc-port: findConstructorDeclaration @6.0.3
    /// tsc-hash: 39fbf7ea056a909825faed464e1bb64ae7a1d51960d447e54ac1cc9b3780bc72
    /// tsc-span: _tsc.js:19508-19515
    pub(crate) fn find_constructor_declaration(&self, class: NodeId) -> Option<NodeId> {
        let members = match self.data_of(class) {
            NodeData::ClassDeclaration(data) => data.members,
            NodeData::ClassExpression(data) => data.members,
            _ => return None,
        };
        self.nodes_of_array(members).into_iter().find(|&member| {
            self.kind_of(member) == SyntaxKind::Constructor
                && body_of(&tsc_syntax::Published, member).is_some()
        })
    }

    /// tsgo's parser turns the entity name of an interface `extends`
    /// element or a class `implements` element into a type reference with a
    /// qualified name (parser.go parseTypeHeritageClauseElement,
    /// convertEntityNameExpressionToEntityName); tsc 6.0 kept the property
    /// access expression, and so does this parser. The error paths of
    /// resolveQualifiedName that read QualifiedName nodes — the `typeof`
    /// suggestion for a value used as a type (TS2749) and the
    /// type-not-namespace diagnostic (TS2713) — therefore apply to such a
    /// chain. Returns the outermost access of the chain `name` belongs to
    /// when that chain is the whole entity name of a type heritage element
    /// (identifiers and property accesses only, no optional chain), the
    /// node tsgo's qualified name would occupy.
    fn type_heritage_qualified_name_root(&self, name: NodeId) -> Option<NodeId> {
        let mut root = name;
        while let Some(parent) = self.parent_of(root) {
            let Some(data) = self.record_of(parent).as_property_access_expression() else {
                break;
            };
            if data.expression != Some(root) {
                break;
            }
            root = parent;
        }
        let element = self.parent_of(root)?;
        let element_data = self
            .record_of(element)
            .as_expression_with_type_arguments()?;
        if element_data.expression != Some(root) {
            return None;
        }
        let clause = self.parent_of(element)?;
        let clause_data = self.record_of(clause).as_heritage_clause()?;
        let owner = self.parent_of(clause)?;
        let is_type_heritage = match self.kind_of(owner) {
            SyntaxKind::InterfaceDeclaration => clause_data.token == SyntaxKind::ExtendsKeyword,
            SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression => {
                clause_data.token == SyntaxKind::ImplementsKeyword
            }
            _ => false,
        };
        if !is_type_heritage {
            return None;
        }
        // isValidHeritageTypeReferenceExpression: identifiers and property
        // accesses with present names and no optional chain.
        let mut current = root;
        loop {
            match self.data_of(current) {
                NodeData::PropertyAccessExpression(data) => {
                    if node_util::is_optional_chain(&Published, current)
                        || !matches!(data.name, Some(name) if self.kind_of(name) == SyntaxKind::Identifier)
                    {
                        return None;
                    }
                    current = data.expression?;
                }
                _ => {
                    return (self.kind_of(current) == SyntaxKind::Identifier
                        && self.pos_of(current) != self.end_of(current))
                    .then_some(root);
                }
            }
        }
    }

    /// Whether `node` is an inner part of a type heritage element's entity
    /// name (`type_heritage_qualified_name_root`): a name or access below
    /// the whole name, other than the last name. tsgo's parser makes these
    /// the left sides of qualified names, which are neither type nodes nor
    /// expressions (`getTypeOfNode` gives them the error type).
    pub(crate) fn is_inner_type_heritage_name(&self, node: NodeId) -> bool {
        // The name of an access stands where its access does.
        let access = match self
            .parent_of(node)
            .map(|parent| (parent, self.data_of(parent)))
        {
            Some((parent, NodeData::PropertyAccessExpression(data))) if data.name == Some(node) => {
                parent
            }
            _ => node,
        };
        self.type_heritage_qualified_name_root(access)
            .is_some_and(|root| root != access)
    }

    /// tsrs-native: typed HeritageClause projection for tsc's direct
    /// token comparison.
    pub(crate) fn heritage_clause_is_extends(&self, clause: NodeId) -> bool {
        matches!(self.record_of(clause).as_heritage_clause(), Some(data) if data.token == SyntaxKind::ExtendsKeyword)
    }

    fn is_class_element_kind(&self, node: NodeId) -> bool {
        matches!(
            self.kind_of(node),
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

    fn export_declaration_of_specifier_has_module_specifier(&self, specifier: NodeId) -> bool {
        let Some(declaration) = self
            .parent_of(specifier)
            .and_then(|named| self.parent_of(named))
        else {
            return false;
        };
        matches!(
            self.data_of(declaration),
            NodeData::ExportDeclaration(data) if data.module_specifier.is_some()
        )
    }

    /// tsrs-native: typed AST projection for tsc's direct declaration
    /// `type` property access.
    pub fn type_annotation_of(&self, node: NodeId) -> Option<NodeId> {
        let record = self.record_of(node);
        match record.kind {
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
            | SyntaxKind::TypeAssertionExpression => record.type_field(),
            _ => None,
        }
    }

    fn parameters_of(&self, node: NodeId) -> crate::annotate::NodeIds<'a> {
        let parameters = match self.data_of(node) {
            NodeData::FunctionDeclaration(data) => data.parameters,
            NodeData::FunctionExpression(data) => data.parameters,
            NodeData::ArrowFunction(data) => data.parameters,
            NodeData::MethodDeclaration(data) => data.parameters,
            NodeData::GetAccessor(data) => data.parameters,
            NodeData::SetAccessor(data) => data.parameters,
            NodeData::Constructor(data) => data.parameters,
            _ => None,
        };
        self.nodes_of_array(parameters)
    }

    fn nodes_of_array(
        &self,
        array: Option<tsc_syntax::NodeArrayId>,
    ) -> crate::annotate::NodeIds<'a> {
        self.nodes_of(array)
    }

    fn child_nodes_of(&self, node: NodeId) -> Vec<NodeId> {
        let mut children = Vec::new();
        tsc_syntax::for_each_child(&Published, Published.node(node), |child| {
            children.push(child);
            false
        });
        children
    }

    /// tsgo `ast.IsTypeNodeKind` (utilities.go:775-798), with the JSDoc
    /// types.
    pub(crate) fn is_type_node_kind(&self, kind: SyntaxKind) -> bool {
        type_node_kind(kind)
    }
}

/// [`CheckerState::is_type_node_kind`] without a checker: the test reads the
/// kind alone.
pub(crate) const fn type_node_kind(kind: SyntaxKind) -> bool {
    (kind.value() >= SyntaxKind::TypePredicate.value()
        && kind.value() <= SyntaxKind::ImportType.value())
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
}

impl<'a> CheckerState<'a> {
    /// tsc findAncestor(node, predicate) for a single kind.
    /// tsrs-native: fixed-predicate Rust adapter around the syntax
    /// ancestor walk; tsc passes a JavaScript predicate closure.
    pub(crate) fn find_ancestor_of_kind(&self, node: NodeId, kind: SyntaxKind) -> Option<NodeId> {
        let mut current = Some(node);
        while let Some(node) = current {
            if self.kind_of(node) == kind {
                return Some(node);
            }
            current = self.parent_of(node);
        }
        None
    }

    /// tsc getDeclarationOfKind.
    /// tsc-port: getDeclarationOfKind @6.0.3
    /// tsc-hash: d34933434824a0ff76b3eb034566feb42e6054c05caf812831c45ba8aed59e3c
    /// tsc-span: _tsc.js:12642-12652
    pub(crate) fn declaration_of_kind(&self, symbol: SymbolId, kind: SyntaxKind) -> Option<NodeId> {
        self.binder
            .symbol(symbol)
            .declarations()
            .iter()
            .copied()
            .find(|&declaration| self.kind_of(declaration) == kind)
    }
}

/// TypeScript 7.1's `getFeatureMap` first-lib keys in source order
/// (`IteratorConstructor`, `RawJSON` and `JSON` are new; `ErrorConstructor`
/// and `Uint8ArrayConstructor` moved from `esnext` to `es2026`).
static SCRIPT_TARGET_FEATURE_FIRST_LIB_7_1: &[(&str, &str)] = &[
    ("Array", "es2015"),
    ("Iterator", "es2015"),
    ("IteratorConstructor", "es2026"),
    ("RawJSON", "es2026"),
    ("JSON", "es2026"),
    ("AsyncIterator", "es2015"),
    ("ArrayBuffer", "es2024"),
    ("Atomics", "es2017"),
    ("SharedArrayBuffer", "es2017"),
    ("AsyncIterable", "es2018"),
    ("AsyncIterableIterator", "es2018"),
    ("AsyncGenerator", "es2018"),
    ("AsyncGeneratorFunction", "es2018"),
    ("RegExp", "es2015"),
    ("RegExpConstructor", "es2025"),
    ("Reflect", "es2015"),
    ("ArrayConstructor", "es2015"),
    ("ObjectConstructor", "es2015"),
    ("NumberConstructor", "es2015"),
    ("Math", "es2015"),
    ("Map", "es2015"),
    ("MapConstructor", "es2024"),
    ("Set", "es2015"),
    ("PromiseConstructor", "es2015"),
    ("Symbol", "es2015"),
    ("WeakMap", "es2015"),
    ("WeakSet", "es2015"),
    ("String", "es2015"),
    ("StringConstructor", "es2015"),
    ("DateTimeFormat", "es2017"),
    ("Promise", "es2015"),
    ("RegExpMatchArray", "es2018"),
    ("RegExpExecArray", "es2018"),
    ("Intl", "es2018"),
    ("NumberFormat", "es2018"),
    ("SymbolConstructor", "es2020"),
    ("DataView", "es2020"),
    ("BigInt", "es2020"),
    ("RelativeTimeFormat", "es2020"),
    ("Int8Array", "es2022"),
    ("Uint8Array", "es2022"),
    ("Uint8ClampedArray", "es2022"),
    ("Int16Array", "es2022"),
    ("Uint16Array", "es2022"),
    ("Int32Array", "es2022"),
    ("Uint32Array", "es2022"),
    ("Float16Array", "es2025"),
    ("Float32Array", "es2022"),
    ("Float64Array", "es2022"),
    ("BigInt64Array", "es2020"),
    ("BigUint64Array", "es2020"),
    ("Error", "es2022"),
    ("ErrorConstructor", "es2026"),
    ("Uint8ArrayConstructor", "es2026"),
    ("DisposableStack", "esnext"),
    ("AsyncDisposableStack", "esnext"),
    ("Date", "esnext"),
];

/// tsc-port: getSuggestedLibForNonExistentName @6.0.3
/// tsc-hash: b60265e4566246083d64e6d4fc258cac9ecc7c3e156ac3218c439b565375f46b
/// tsc-span: _tsc.js:75476-75481
/// TypeScript 7.1: `Checker.getSuggestedLibForNonExistentName` over its
/// `getFeatureMap`.
pub(crate) fn get_suggested_lib_for_non_existent_name(name: impl NameKey) -> Option<&'static str> {
    let name = name.name();
    SCRIPT_TARGET_FEATURE_FIRST_LIB_7_1
        .iter()
        .find(|(type_name, _)| name == *type_name)
        .map(|(_, lib)| *lib)
}

/// tsc-port: isPrimitiveTypeName @6.0.3
/// tsc-hash: bca4359c333883add2e1cf67e043cd84811da2258483f0e2ab470b6b7f9d6bda
/// tsc-span: _tsc.js:48334-48336
fn is_primitive_type_name(name: JsStr<'_>) -> bool {
    matches!(
        name.as_str(),
        Some("any" | "string" | "number" | "boolean" | "never" | "unknown")
    )
}

/// tsc-port: isES2015OrLaterConstructorName @6.0.3
/// tsc-hash: a4d548ad3ba4c80e8c8d1b5e08e91b627c64f32f7fb4aa2ae8ea38f05c466ac5
/// tsc-span: _tsc.js:48400-48411
fn is_es2015_or_later_constructor_name(name: JsStr<'_>) -> bool {
    matches!(
        name.as_str(),
        Some("Promise" | "Symbol" | "Map" | "WeakMap" | "Set" | "WeakSet")
    )
}

#[cfg(test)]
#[path = "../tests/unit/resolve/tests.rs"]
mod tests;

// Compile the sparse set into one test for every step of the scope walk.
const PASS_THROUGH_SCOPE_KINDS: [bool; SyntaxKind::Count as usize + 1] = {
    let mut kinds = [false; SyntaxKind::Count as usize + 1];
    let mut i = 0;
    while i < kinds.len() {
        if let Some(kind) = SyntaxKind::from_u16(i as u16) {
            kinds[i] = is_pass_through_scope_kind(kind);
        }
        i += 1;
    }
    kinds
};

/// tsrs H4.6: see the pass-through branch in resolve_name_full.
const fn is_pass_through_scope_kind(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Identifier
            | SyntaxKind::QualifiedName
            | SyntaxKind::CallExpression
            | SyntaxKind::NewExpression
            | SyntaxKind::PropertyAccessExpression
            | SyntaxKind::ElementAccessExpression
            | SyntaxKind::ExpressionStatement
            | SyntaxKind::ReturnStatement
            | SyntaxKind::IfStatement
            | SyntaxKind::SwitchStatement
            | SyntaxKind::CaseClause
            | SyntaxKind::DefaultClause
            | SyntaxKind::WhileStatement
            | SyntaxKind::DoStatement
            | SyntaxKind::TryStatement
            | SyntaxKind::ThrowStatement
            | SyntaxKind::LabeledStatement
            | SyntaxKind::ModuleBlock
            | SyntaxKind::VariableDeclaration
            | SyntaxKind::VariableDeclarationList
            | SyntaxKind::VariableStatement
            | SyntaxKind::ObjectLiteralExpression
            | SyntaxKind::PropertyAssignment
            | SyntaxKind::ShorthandPropertyAssignment
            | SyntaxKind::SpreadAssignment
            | SyntaxKind::ArrayLiteralExpression
            | SyntaxKind::BinaryExpression
            | SyntaxKind::ParenthesizedExpression
            | SyntaxKind::ConditionalExpression
            | SyntaxKind::PrefixUnaryExpression
            | SyntaxKind::PostfixUnaryExpression
            | SyntaxKind::TypeOfExpression
            | SyntaxKind::VoidExpression
            | SyntaxKind::DeleteExpression
            | SyntaxKind::AwaitExpression
            | SyntaxKind::YieldExpression
            | SyntaxKind::SpreadElement
            | SyntaxKind::SatisfiesExpression
            | SyntaxKind::NonNullExpression
            | SyntaxKind::TemplateExpression
            | SyntaxKind::TemplateSpan
            | SyntaxKind::TaggedTemplateExpression
            | SyntaxKind::JsxElement
            | SyntaxKind::JsxSelfClosingElement
            | SyntaxKind::JsxOpeningElement
            | SyntaxKind::JsxAttributes
            | SyntaxKind::JsxAttribute
            | SyntaxKind::JsxExpression
            | SyntaxKind::JsxFragment
            | SyntaxKind::TypeReference
            | SyntaxKind::PropertySignature
            | SyntaxKind::TypeLiteral
            | SyntaxKind::UnionType
            | SyntaxKind::IntersectionType
            | SyntaxKind::ArrayType
            | SyntaxKind::IndexedAccessType
            | SyntaxKind::ParenthesizedType
            | SyntaxKind::TupleType
            | SyntaxKind::TypeOperator
            | SyntaxKind::TypePredicate
            | SyntaxKind::TypeParameter
            | SyntaxKind::HeritageClause
            | SyntaxKind::EnumMember
    )
}
