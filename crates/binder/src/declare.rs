//! m2-binder-steps.md stage 3.2: declareSymbol — the merge engine —
//! with its supporting pieces (addDeclarationToSymbol,
//! getDeclarationName, the duplicate-declaration report family).

use rustc_hash::FxHashMap;
use std::sync::Arc;

use crate::node_util::{
    declaration_name_to_string, get_containing_class, get_error_span_for_node,
    get_escaped_text_of_identifier_or_literal, get_escaped_text_of_jsx_namespaced_name,
    get_name_of_declaration, get_text_of_identifier_or_literal, has_dynamic_name,
    has_syntactic_modifier, is_ambient_module, is_global_scope_augmentation,
    is_jsdoc_construct_signature, is_property_name_literal, is_signed_numeric_literal,
    is_string_or_numeric_literal_like, kind_of, literal_text_of, module_export_name_is_default,
    node_is_missing, parent_of,
};
use crate::symbols::{
    escape_leading_underscores, relocate_symbol_table_values, unescape_leading_underscores,
    EscapedNameSet, InternalSymbolName, SymbolArena, SymbolId, SymbolIdentityRelocation,
    SymbolTable,
};
use tsc_diagnostics::{
    gen as diagnostics, Diagnostic, DiagnosticArgument, DiagnosticList, DiagnosticMessage,
    MessageChain, RelatedInfo,
};
use tsc_store::{StoreRecord, StoreVec};
use tsc_syntax::{NodeArena, NodeData, NodeId, SourceFile, SyntaxKind};
use tsc_types::{
    EscapedName, IdentityClaim, IdentityDomain, IdentityError, IdentityLease, IdentityRange,
    IdentitySpace, JsString, ModifierFlags, NodeFlags, SymbolFlags, TRANSIENT_SYMBOL_BIT,
};

#[path = "library_image.rs"]
pub mod library_image;

/// Which symbol table a declaration lands in. tsc passes the table
/// object; the arena design passes its owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TableRef {
    /// `container.locals` of a scope-owning node.
    Locals(NodeId),
    Members(SymbolId),
    Exports(SymbolId),
    /// tsc file.symbol.globalExports (bindNamespaceExportDeclaration).
    GlobalExports(SymbolId),
}

/// The binder for one source file. Grows container/flow state in
/// stages 3.3–3.5; stage 3.2 carries the symbol side only.
/// Numeric identity side tables use `FxHashMap`; ordered name tables retain
/// `SymbolTable`. Construct identity maps with `Default` or `collect`.
pub struct BinderWorker<'a> {
    pub source: &'a mut SourceFile,
    /// tsc isInJSFile of the file: the root's parse-time JavaScriptFile flag,
    /// read once (the walk asks for every node).
    pub(crate) in_js_file: bool,
    /// tsc file.commonJsModuleIndicator.
    pub common_js_module_indicator: Option<NodeId>,
    pub symbols: SymbolArena,
    /// tsc node.symbol (set by addDeclarationToSymbol).
    pub node_symbol: NodeSymbolMap,
    /// tsc node.localSymbol (set by declareModuleMember).
    pub node_local_symbol: FxHashMap<NodeId, SymbolId>,
    /// tsc container.locals, keyed by the scope-owning node.
    pub locals: FxHashMap<NodeId, SymbolTable>,
    pub bind_diagnostics: DiagnosticList,
    /// tsc file.classifiableNames (insertion-ordered Set).
    pub classifiable_names: EscapedNameSet,
    /// tsc getSymbolId's lazily-assigned global symbol ids; the counter
    /// is program-wide in tsc, so it is seedable for multi-file binds.
    assigned_symbol_ids: FxHashMap<SymbolId, u32>,
    private_name_serial_base: u32,
    next_symbol_id: u32,
    private_name_serial_lease: Option<IdentityLease>,

    // ---- container state (stage 3.3, bindContainer 42734) ----
    pub container: Option<NodeId>,
    pub this_parent_container: Option<NodeId>,
    pub block_scope_container: Option<NodeId>,
    /// tsgo Binder.expandoAssignments (TypeScript 7.1): Property and
    /// Object.defineProperty assignment declarations with the container and
    /// block-scope container they were seen in, bound after the whole file.
    pub expando_assignments: Vec<(NodeId, Option<NodeId>, Option<NodeId>)>,
    pub last_container: Option<NodeId>,
    /// tsc container.nextContainer chain (addToContainerChain).
    pub next_container: FxHashMap<NodeId, NodeId>,
    /// tsc file.patternAmbientModules (bindModuleDeclaration).
    pub pattern_ambient_modules: Vec<(JsString, JsString, SymbolId)>,

    // ---- flow state (stage 3.3 scaffolding, stage 3.5 fills) ----
    pub flow: crate::flow::FlowArena,
    pub unreachable_flow: crate::flow::FlowId,
    pub current_flow: Option<crate::flow::FlowId>,
    pub current_break_target: Option<crate::flow::FlowId>,
    pub current_continue_target: Option<crate::flow::FlowId>,
    pub current_return_target: Option<crate::flow::FlowId>,
    pub current_true_target: Option<crate::flow::FlowId>,
    pub current_false_target: Option<crate::flow::FlowId>,
    pub current_exception_target: Option<crate::flow::FlowId>,
    pub pre_switch_case_flow: Option<crate::flow::FlowId>,
    /// tsc node.flowNode / endFlowNode / returnFlowNode side tables.
    pub node_flow: NodeFlowMap,
    pub node_end_flow: FxHashMap<NodeId, crate::flow::FlowId>,
    pub node_return_flow: FxHashMap<NodeId, crate::flow::FlowId>,
    /// tsc ConditionalExpression flowNodeWhenTrue/WhenFalse (stamped in
    /// return position, consumed by the checker M5).
    pub node_flow_when_true: FxHashMap<NodeId, crate::flow::FlowId>,
    pub node_flow_when_false: FxHashMap<NodeId, crate::flow::FlowId>,
    /// tsc SwitchStatement.possiblyExhaustive.
    pub possibly_exhaustive: FxHashMap<NodeId, bool>,
    /// tsc clause.fallthroughFlowNode (noFallthroughCasesInSwitch).
    pub node_fallthrough_flow: FxHashMap<NodeId, crate::flow::FlowId>,
    /// tsc activeLabelList (a stack; tsc uses a linked list).
    pub active_label_list: Vec<crate::flow::ActiveLabel>,
    pub(crate) active_label_buffers: Vec<Vec<crate::flow::ActiveLabel>>,

    // ---- walk state ----
    pub seen_this_keyword: bool,
    pub in_assignment_pattern: bool,
    pub has_explicit_return: bool,
    pub in_return_position: bool,
    pub has_flow_effects: bool,
    /// tsc emitFlags (NodeFlags bits accumulated onto the SourceFile).
    pub emit_flags: i32,
    /// tsc delayedTypeAliases: JSDoc typedef/callback/enum tags bind
    /// their type expression and scope declaration after the ordinary
    /// source walk has established every host container.
    pub delayed_type_aliases: Vec<NodeId>,
    /// tsc jsDocImports: import clauses bind after the ordinary JSDoc
    /// walk, in the enclosing scope of the last attached JSDoc host.
    pub js_doc_imports: Vec<NodeId>,
    /// See [`BindData`]'s field.
    tree_claim: TreeClaim,
}

/// The completed, checker-consumed half of one bind operation.
///
/// `BinderWorker` is the temporary worker: it borrows the parsed source
/// (and, like tsgo's binder, reads no compiler options) while it walks
/// containers and builds this record. Once
/// publication succeeds, callers retain only `BindData`; no walk cursor,
/// borrowed input, or in-flight target is carried into a Program snapshot.
/// Its numeric identity maps use `FxHashMap`, as in `BinderWorker`.
#[derive(Clone, Debug)]
pub struct BindData {
    pub common_js_module_indicator: Option<NodeId>,
    pub symbols: SymbolArena,
    pub node_symbol: BoundNodeSymbols,
    pub node_local_symbol: FxHashMap<NodeId, SymbolId>,
    pub locals: FxHashMap<NodeId, SymbolTable>,
    pub bind_diagnostics: DiagnosticList,
    pub classifiable_names: EscapedNameSet,
    pub assigned_symbol_ids: FxHashMap<SymbolId, u32>,
    pub private_name_serial_base: u32,
    pub next_symbol_id: u32,
    pub private_name_serial_lease: Option<IdentityLease>,
    pub next_container: FxHashMap<NodeId, NodeId>,
    pub pattern_ambient_modules: Vec<(JsString, JsString, SymbolId)>,
    pub flow: crate::flow::FlowArena,
    pub unreachable_flow: crate::flow::FlowId,
    pub node_flow: NodeFlowMap,
    pub node_end_flow: FxHashMap<NodeId, crate::flow::FlowId>,
    pub node_return_flow: FxHashMap<NodeId, crate::flow::FlowId>,
    pub node_flow_when_true: FxHashMap<NodeId, crate::flow::FlowId>,
    pub node_flow_when_false: FxHashMap<NodeId, crate::flow::FlowId>,
    pub possibly_exhaustive: FxHashMap<NodeId, bool>,
    pub node_fallthrough_flow: FxHashMap<NodeId, crate::flow::FlowId>,
    pub emit_flags: i32,
    /// The bind's claim on its tree's node positions, where the per-node
    /// tables above sit; it outlives them (the fields drop in order).
    _tree_claim: TreeClaim,
}

/// The exclusive use of a published tree's node positions in the stores
/// for one bind's per-node tables: a tree is bound once at a time, since a
/// Program reads the tables by position. None for an unpublished tree. A
/// clone of a bind copies its tables to the heap, so it claims nothing.
#[derive(Debug, Default)]
struct TreeClaim {
    _claim: Option<IdentityClaim>,
}

impl Clone for TreeClaim {
    fn clone(&self) -> Self {
        Self { _claim: None }
    }
}

/// Compatibility name retained for existing binder/checker callers. New
/// publication code should name the worker explicitly as `BinderWorker` and
/// retain only `BindData` in an owned document.
pub type Binder<'a> = BinderWorker<'a>;

/// What bind results allocate, by structure (memory accounting).
#[derive(Clone, Debug, Default)]
pub struct BinderMemory {
    pub symbols: usize,
    pub symbol_bytes: usize,
    /// Heap bytes of symbol names, declaration lists and assignment members.
    pub symbol_owned_bytes: usize,
    /// Each distinct member/export table (shared between symbols) and its bytes.
    pub tables: FxHashMap<*const SymbolTable, usize>,
    pub locals: usize,
    pub local_bytes: usize,
    pub node_symbol_bytes: usize,
    pub node_flow_bytes: usize,
    pub flow_nodes: usize,
    pub flow_bytes: usize,
    pub flow_antecedent_bytes: usize,
    pub map_bytes: usize,
    pub classifiable_names: usize,
    pub classifiable_name_initialized_bytes: usize,
    pub classifiable_name_bytes: usize,
    pub heap_record_bytes: usize,
    pub declaration_store_bytes: usize,
}

impl BindData {
    /// Where the file's published bind records are - symbols, the node ->
    /// symbol slots, the node -> flow slots - for `tsc_store::retire_spans`,
    /// added to `spans`. (The hash maps and the flow nodes are on the heap.)
    pub fn published_spans(&self, spans: &mut Vec<(usize, usize)>) {
        spans.extend(self.symbols.published_span());
        self.node_symbol.published_spans(spans);
        spans.extend(self.node_flow.published_span());
    }

    /// Add this file's bind results to `usage`.
    pub fn add_memory_usage(&self, usage: &mut BinderMemory) {
        fn map_bytes<K, V>(map: &FxHashMap<K, V>) -> usize {
            map.capacity() * (std::mem::size_of::<(K, V)>() + 1) * 8 / 7
        }
        let (symbols, symbol_bytes, owned) = self.symbols.memory_usage(&mut usage.tables);
        let (names, initialized, requested) = self.classifiable_names.memory_usage();
        usage.classifiable_names += names;
        usage.classifiable_name_initialized_bytes += initialized;
        usage.classifiable_name_bytes += requested;
        usage.heap_record_bytes += self.symbols.record_heap_bytes()
            + self.node_symbol.heap_capacity_bytes()
            + self.node_flow.slots.heap_capacity_bytes()
            + map_bytes(&self.node_flow.overflow);
        usage.declaration_store_bytes += self.symbols.declaration_store_bytes();
        usage.symbols += symbols;
        usage.symbol_bytes += symbol_bytes;
        usage.symbol_owned_bytes += owned;
        usage.locals += self.locals.len();
        usage.local_bytes += map_bytes(&self.locals)
            + self
                .locals
                .values()
                .map(SymbolTable::heap_bytes)
                .sum::<usize>();
        usage.node_symbol_bytes += self.node_symbol.heap_bytes();
        usage.node_flow_bytes += self.node_flow.heap_bytes();
        let (flow_nodes, flow_bytes, antecedent_bytes) = self.flow.memory_usage();
        usage.flow_nodes += flow_nodes;
        usage.flow_bytes += flow_bytes;
        usage.flow_antecedent_bytes += antecedent_bytes;
        usage.map_bytes += map_bytes(&self.node_local_symbol)
            + map_bytes(&self.assigned_symbol_ids)
            + map_bytes(&self.next_container)
            + map_bytes(&self.node_end_flow)
            + map_bytes(&self.node_return_flow)
            + map_bytes(&self.node_flow_when_true)
            + map_bytes(&self.node_flow_when_false)
            + map_bytes(&self.possibly_exhaustive)
            + map_bytes(&self.node_fallthrough_flow);
    }
}

/// The locals tables a bound file keeps: those with entries, in a map of
/// their size. A scope whose table stayed empty keeps its `HAS_LOCALS` bit,
/// and its readers answer [`crate::EMPTY_SYMBOL_TABLE`] for it; the binder
/// sized its map for the file's node count, the bound file holds this one
/// to the end.
fn kept_locals(locals: FxHashMap<NodeId, SymbolTable>) -> FxHashMap<NodeId, SymbolTable> {
    let kept = locals.values().filter(|table| !table.is_empty()).count();
    let mut tables = FxHashMap::with_capacity_and_hasher(kept, Default::default());
    tables.extend(locals.into_iter().filter(|(_, table)| !table.is_empty()));
    tables
}

impl BindData {
    /// Clone only the completed result for a compatibility adapter. The
    /// production snapshot path uses `Binder::into_bind_data` to move these
    /// fields without retaining the worker or borrowing its source.
    pub fn from_binder(binder: &BinderWorker<'_>) -> Self {
        Self {
            common_js_module_indicator: binder.common_js_module_indicator,
            symbols: binder.symbols.clone(),
            node_symbol: binder.node_symbol.clone().pack(),
            node_local_symbol: binder.node_local_symbol.clone(),
            locals: kept_locals(binder.locals.clone()),
            bind_diagnostics: binder.bind_diagnostics.clone(),
            classifiable_names: binder.classifiable_names.clone(),
            assigned_symbol_ids: binder.assigned_symbol_ids.clone(),
            private_name_serial_base: binder.private_name_serial_base,
            next_symbol_id: binder.next_symbol_id,
            private_name_serial_lease: binder.private_name_serial_lease.clone(),
            next_container: binder.next_container.clone(),
            pattern_ambient_modules: binder.pattern_ambient_modules.clone(),
            flow: binder.flow.frozen(),
            unreachable_flow: binder.unreachable_flow,
            node_flow: binder.node_flow.clone(),
            node_end_flow: binder.node_end_flow.clone(),
            node_return_flow: binder.node_return_flow.clone(),
            node_flow_when_true: binder.node_flow_when_true.clone(),
            node_flow_when_false: binder.node_flow_when_false.clone(),
            possibly_exhaustive: binder.possibly_exhaustive.clone(),
            node_fallthrough_flow: binder.node_fallthrough_flow.clone(),
            emit_flags: binder.emit_flags,
            _tree_claim: binder.tree_claim.clone(),
        }
    }

    pub fn symbol_identity_lease(&self) -> Option<&IdentityLease> {
        self.symbols.identity_lease()
    }

    pub fn private_name_serial_lease(&self) -> Option<&IdentityLease> {
        self.private_name_serial_lease.as_ref()
    }

    /// tsrs-native: verifies that every persistent identity carried by the published bind
    /// belongs to one document domain. Publication paths use this before a
    /// `BindData` enters an owned Program store; a partial or cross-domain
    /// record must fail closed rather than becoming a cacheable variant.
    pub fn identity_owned_by(&self, domain: &IdentityDomain) -> bool {
        self.symbol_identity_lease()
            .is_some_and(|lease| lease.belongs_to(domain))
            && self
                .private_name_serial_lease()
                .is_some_and(|lease| lease.belongs_to(domain))
    }

    pub fn next_symbol_id(&self) -> u32 {
        self.next_symbol_id
    }

    /// The binder's view of tsc node.flags for `node` of `arena`, this
    /// document's syntax.
    pub fn flags_of(&self, node: NodeId, arena: &NodeArena) -> NodeFlags {
        NodeFlags::from_bits(arena.node(node).flags & !HAS_LOCALS)
    }
}

impl<'a> BinderWorker<'a> {
    pub fn new(source: &'a mut SourceFile) -> Self {
        Self::with_symbol_id_seed(source, 1)
    }

    pub fn with_symbol_id_seed(source: &'a mut SourceFile, next_symbol_id: u32) -> Self {
        Self::with_bases(source, next_symbol_id, 0)
    }

    /// Program bind (M4 5.0): file N's symbols allocate from
    /// `symbol_base` so SymbolIds are program-unique, mirroring the
    /// parse-side NodeId bases (ParseOptions::node_id_base).
    pub fn with_bases(source: &'a mut SourceFile, next_symbol_id: u32, symbol_base: u32) -> Self {
        // About one symbol per six nodes: size the arena once instead of
        // growing (and moving every symbol) a dozen times.
        let symbols =
            SymbolArena::with_base_and_capacity(symbol_base, source.arena.nodes().len() / 6);
        Self::with_symbols(source, next_symbol_id, symbols)
    }

    fn with_symbols(source: &'a mut SourceFile, next_symbol_id: u32, symbols: SymbolArena) -> Self {
        // Before the tables below claim the tree's node positions.
        let tree_claim = TreeClaim {
            _claim: source.arena.identity_leases().map(|leases| {
                leases
                    .nodes
                    .claim()
                    .expect("a published tree is bound once at a time")
            }),
        };
        let node_count = source.arena.nodes().len();
        let mut flow = crate::flow::FlowArena::for_bind_with_capacity_hint(node_count);
        // tsc createBinder: unreachableFlow is allocated once up front.
        let unreachable_flow = flow.create_flow_node(
            tsc_types::FlowFlags::UNREACHABLE,
            crate::flow::FlowPayload::None,
            None,
        );
        // Sized from the node count so the per-node maps do not rehash a
        // dozen times while a large source binds (about one declaration per
        // eight nodes in ordinary code).
        Self {
            in_js_file: crate::node_util::node_flags(source, source.root)
                .intersects(NodeFlags::JAVA_SCRIPT_FILE),
            common_js_module_indicator: None,
            symbols,
            node_symbol: NodeSymbolMap::for_tree(&source.arena),
            node_local_symbol: FxHashMap::default(),
            locals: FxHashMap::with_capacity_and_hasher(node_count / 32, Default::default()),
            bind_diagnostics: Vec::new(),
            classifiable_names: EscapedNameSet::new(),
            assigned_symbol_ids: FxHashMap::default(),
            private_name_serial_base: next_symbol_id,
            next_symbol_id,
            private_name_serial_lease: None,
            container: None,
            this_parent_container: None,
            block_scope_container: None,
            expando_assignments: Vec::new(),
            last_container: None,
            next_container: FxHashMap::default(),
            pattern_ambient_modules: Vec::new(),
            flow,
            unreachable_flow,
            current_flow: None,
            current_break_target: None,
            current_continue_target: None,
            current_return_target: None,
            current_true_target: None,
            current_false_target: None,
            current_exception_target: None,
            pre_switch_case_flow: None,
            node_flow: NodeFlowMap::for_tree(&source.arena),
            node_end_flow: FxHashMap::default(),
            node_return_flow: FxHashMap::default(),
            node_flow_when_true: FxHashMap::default(),
            node_flow_when_false: FxHashMap::default(),
            possibly_exhaustive: FxHashMap::default(),
            node_fallthrough_flow: FxHashMap::default(),
            active_label_list: Vec::new(),
            active_label_buffers: Vec::new(),
            seen_this_keyword: false,
            in_assignment_pattern: false,
            has_explicit_return: false,
            in_return_position: false,
            has_flow_effects: false,
            emit_flags: 0,
            delayed_type_aliases: Vec::new(),
            js_doc_imports: Vec::new(),
            tree_claim,
            source,
        }
    }

    /// tsc node.flags, written in place while this worker exclusively borrows
    /// the source. The locals marker is private to the binder/checker.
    pub fn flags_of(&self, node: NodeId) -> NodeFlags {
        NodeFlags::from_bits(self.source.arena.node(node).flags & !HAS_LOCALS)
    }

    /// IdentifierIsInJSDocNamespace aliases HasAsyncFunctions. On identifiers
    /// the parser supplies this bit and binding preserves it.
    #[inline(always)]
    pub(crate) fn identifier_is_in_jsdoc_namespace(&self, node: NodeId) -> bool {
        self.source.arena.node(node).flags & NodeFlags::IDENTIFIER_IS_IN_JS_DOC_NAMESPACE.bits()
            != 0
    }

    /// Keep the private marker equal to whether `node` has a locals table.
    pub(crate) fn set_has_locals(&mut self, node: NodeId, has_locals: bool) {
        let flags = self.source.arena.node_flags_mut(node);
        if has_locals {
            *flags |= HAS_LOCALS;
        } else {
            *flags &= !HAS_LOCALS;
        }
    }

    /// `node`'s locals table, created (with its bit) on first use.
    pub(crate) fn locals_entry(&mut self, node: NodeId) -> &mut SymbolTable {
        self.set_has_locals(node, true);
        self.locals.entry(node).or_default()
    }

    pub fn set_flags_of(&mut self, node: NodeId, flags: NodeFlags) {
        let record_flags = self.source.arena.node_flags_mut(node);
        debug_assert_eq!(
            flags.bits() & !BINDER_NODE_FLAG_MASK,
            *record_flags & !(BINDER_NODE_FLAG_MASK | HAS_LOCALS),
            "the binder changes only the node flags it owns"
        );
        *record_flags =
            (*record_flags & !BINDER_NODE_FLAG_MASK) | (flags.bits() & BINDER_NODE_FLAG_MASK);
    }

    pub fn next_symbol_id(&self) -> u32 {
        self.next_symbol_id
    }

    pub fn symbol_identity_lease(&self) -> Option<&IdentityLease> {
        self.symbols.identity_lease()
    }

    pub fn private_name_serial_lease(&self) -> Option<&IdentityLease> {
        self.private_name_serial_lease.as_ref()
    }

    pub fn identity_owned_by(&self, domain: &IdentityDomain) -> bool {
        self.source.identity_owned_by(domain)
            && self
                .symbol_identity_lease()
                .is_some_and(|lease| lease.belongs_to(domain))
            && self
                .private_name_serial_lease()
                .is_some_and(|lease| lease.belongs_to(domain))
    }

    /// Bind `source` at local identities (symbol base 0, private-name serial
    /// base 1) without touching any identity domain. The worker must be
    /// relocated with [`Self::relocate_into_identity_domain`] before it joins
    /// a Program. Relocating in Program order on one thread yields exactly
    /// the identities of an in-order [`Self::bind_in_identity_domain`] (an
    /// ephemeral domain's sealed tail and a batch lease both advance the same
    /// bump by the same count), which lets independent files bind on worker
    /// threads first.
    /// Length of the bound source's text (a relocation job's weight).
    pub fn source_text_len(&self) -> usize {
        self.source.text().len()
    }

    pub fn bind_local(source: &'a mut SourceFile) -> Self {
        let mut binder = Self::with_bases(source, 1, 0);
        binder.bind_source_file();
        binder
    }

    /// Bind `source` at identities reserved before binding: symbols are
    /// built in the store over `symbols`, private-name serials allocate from
    /// `serial_base`. The reservations are published afterwards with
    /// [`Self::attach_reserved_leases`], so no identity is rewritten.
    pub fn bind_reserved(
        source: &'a mut SourceFile,
        symbols: IdentityRange,
        serial_base: u32,
    ) -> Self {
        let mut binder = Self::with_symbols(
            source,
            serial_base,
            SymbolArena::at_reserved(symbols.start(), symbols.len()),
        );
        binder.bind_source_file();
        binder
    }

    /// Publish a bind constructed at reserved bases under leases that start
    /// there and may exceed the actual counts (over-approximations leased in
    /// Program order before a parallel bind). `Ok(false)` reports a bind
    /// that outgrew a reservation, with nothing attached; the caller
    /// relocates it with [`Self::relocate_into_identity_domain`] instead.
    pub fn attach_reserved_leases(
        &mut self,
        domain: &IdentityDomain,
        symbol_lease: IdentityLease,
        serial_lease: IdentityLease,
    ) -> Result<bool, IdentityError> {
        if !self.source.identity_owned_by(domain) {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Node,
                detail: "bound source and bind identities would use different domains",
            });
        }
        if !domain.owns(&symbol_lease)
            || !domain.owns(&serial_lease)
            || !symbol_lease.same_domain(&serial_lease)
        {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "reserved bind leases do not share the requested domain",
            });
        }
        if self.private_name_serial_lease.is_some() {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "binder is already identity-owned",
            });
        }
        if serial_lease.space() != IdentitySpace::PrivateNameSerial
            || serial_lease.range().start() != self.private_name_serial_base
        {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "reserved serial lease base differs from the binder seed",
            });
        }
        let (_, serial_count) = self.identity_counts()?;
        if serial_lease.range().len() < serial_count {
            return Ok(false);
        }
        if !self.symbols.attach_reserved_identity_lease(symbol_lease)? {
            return Ok(false);
        }
        self.private_name_serial_lease = Some(serial_lease);
        Ok(true)
    }

    /// Bind one source locally and publish its symbol and private-name
    /// identities once their exact counts are known.
    pub fn bind_in_identity_domain(
        source: &'a mut SourceFile,
        domain: &IdentityDomain,
    ) -> Result<Self, IdentityError> {
        if !source.identity_owned_by(domain) {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Node,
                detail: "bound source does not belong to the requested identity domain",
            });
        }
        let mut binder = Self::with_bases(source, 1, 0);
        binder.bind_source_file();
        binder.relocate_into_identity_domain(domain)?;
        Ok(binder)
    }

    pub fn relocate_into_identity_domain(
        &mut self,
        domain: &IdentityDomain,
    ) -> Result<(), IdentityError> {
        let (symbol_lease, serial_lease) = self.lease_identities(domain)?;
        self.relocate_with_leases(domain, symbol_lease, serial_lease)
    }

    /// Lease this bind's symbol and private-name-serial ranges from `domain`
    /// without touching its tables. Leasing is the only order-dependent step
    /// of a relocation: a caller leases several binds in program order and
    /// may then rewrite them on worker threads with
    /// [`Self::relocate_with_leases`].
    pub fn lease_identities(
        &self,
        domain: &IdentityDomain,
    ) -> Result<(IdentityLease, IdentityLease), IdentityError> {
        if !self.source.identity_owned_by(domain) {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Node,
                detail: "bound source and bind identities would use different domains",
            });
        }
        let (symbol_count, serial_count) = self.identity_counts()?;
        let leases = domain.lease_batch(&[
            (IdentitySpace::Symbol, symbol_count),
            (IdentitySpace::PrivateNameSerial, serial_count),
        ])?;
        bind_leases(leases)
    }

    /// Rewrite every identity of this bind into the leased ranges (the
    /// second half of [`Self::relocate_into_identity_domain`]).
    pub fn relocate_with_leases(
        &mut self,
        domain: &IdentityDomain,
        symbol_lease: IdentityLease,
        serial_lease: IdentityLease,
    ) -> Result<(), IdentityError> {
        self.apply_identity_relocation(domain, symbol_lease, serial_lease)
    }

    fn identity_counts(&self) -> Result<(u32, u32), IdentityError> {
        let symbol_count =
            u32::try_from(self.symbols.len()).map_err(|_| IdentityError::Exhausted {
                space: IdentitySpace::Symbol,
                requested: u32::MAX,
                limit: TRANSIENT_SYMBOL_BIT,
            })?;
        let serial_count = self
            .next_symbol_id
            .checked_sub(self.private_name_serial_base)
            .ok_or(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "private-name serial counter precedes its base",
            })?;
        Ok((symbol_count, serial_count))
    }

    fn apply_identity_relocation(
        &mut self,
        domain: &IdentityDomain,
        symbol_lease: IdentityLease,
        serial_lease: IdentityLease,
    ) -> Result<(), IdentityError> {
        if !domain.owns(&symbol_lease)
            || !domain.owns(&serial_lease)
            || !symbol_lease.same_domain(&serial_lease)
        {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "bind relocation leases do not share the requested domain",
            });
        }
        let symbol_relocation = self.symbols.identity_relocation(&symbol_lease)?;
        validate_serial_lease(
            &serial_lease,
            self.private_name_serial_base,
            self.next_symbol_id,
            false,
        )?;
        let serial_relocation = PrivateNameSerialRelocation {
            old: IdentityRange::new(self.private_name_serial_base, self.next_symbol_id),
            new: serial_lease.range(),
        };
        self.apply_declared_identity_relocation(
            symbol_relocation,
            serial_relocation,
            symbol_lease,
            serial_lease,
        )
    }

    fn table(&mut self, table: TableRef) -> &SymbolTable {
        match table {
            TableRef::Locals(node) => self.locals_entry(node),
            TableRef::Members(symbol) => self.symbols.symbol(symbol).members(),
            TableRef::Exports(symbol) => self.symbols.symbol(symbol).exports(),
            TableRef::GlobalExports(symbol) => &self.symbols.symbol(symbol).extras().global_exports,
        }
    }

    fn table_mut(&mut self, table: TableRef) -> &mut SymbolTable {
        match table {
            TableRef::Locals(node) => self.locals_entry(node),
            TableRef::Members(symbol) => {
                Arc::make_mut(self.symbols.symbol_mut(symbol).members_mut())
            }
            TableRef::Exports(symbol) => {
                Arc::make_mut(self.symbols.symbol_mut(symbol).exports_mut())
            }
            TableRef::GlobalExports(symbol) => {
                Arc::make_mut(&mut self.symbols.symbol_mut(symbol).extras_mut().global_exports)
            }
        }
    }

    /// tsc createSymbol (42513): allocation + the symbolCount bump
    /// (arena length doubles as file.symbolCount).
    fn create_symbol(&mut self, flags: SymbolFlags, name: EscapedName) -> SymbolId {
        self.symbols.alloc(flags, name)
    }

    /// tsc getSymbolId: ids are assigned lazily from a global counter.
    pub fn get_symbol_id(&mut self, symbol: SymbolId) -> u32 {
        if let Some(&id) = self.assigned_symbol_ids.get(&symbol) {
            return id;
        }
        let id = self.next_symbol_id;
        self.next_symbol_id = self
            .next_symbol_id
            .checked_add(1)
            .expect("private-name serial identity space exhausted");
        self.assigned_symbol_ids.insert(symbol, id);
        id
    }

    /// tsc-port: declareSymbol @6.0.3
    /// tsc-hash: cb8ed21f44a66ba3e0ee2c2bbdcc066276c64ca5f4a0cd18d8c8f87883cec24e
    /// tsc-span: _tsc.js:42602-42674
    #[allow(clippy::too_many_arguments)]
    pub fn declare_symbol(
        &mut self,
        table: TableRef,
        parent: Option<SymbolId>,
        node: NodeId,
        includes: SymbolFlags,
        excludes: SymbolFlags,
        is_replaceable_by_method: bool,
        is_computed_name: bool,
    ) -> SymbolId {
        debug_assert!(is_computed_name || !has_dynamic_name(self.source, node));
        let is_default_export = has_syntactic_modifier(self.source, node, ModifierFlags::DEFAULT)
            || kind_of(self.source, node) == SyntaxKind::ExportSpecifier
                && self.export_specifier_name_is_default(node);

        let name: Option<EscapedName> = if is_computed_name {
            Some(EscapedName::internal(InternalSymbolName::COMPUTED))
        } else if is_default_export && parent.is_some() {
            Some(EscapedName::internal(InternalSymbolName::DEFAULT))
        } else {
            self.get_declaration_name(node)
        };

        let symbol = match name {
            None => self.create_symbol(
                SymbolFlags::NONE,
                EscapedName::internal(InternalSymbolName::MISSING),
            ),
            Some(name) => {
                if includes.intersects(SymbolFlags::CLASSIFIABLE) {
                    self.classifiable_names.insert(name);
                }
                let existing = self.table(table).get(name).copied();
                match existing {
                    None => {
                        let symbol = self.create_symbol(SymbolFlags::NONE, name);
                        self.table_mut(table).insert_absent(name, symbol);
                        if is_replaceable_by_method {
                            self.symbols
                                .symbol_mut(symbol)
                                .extras_mut()
                                .is_replaceable_by_method = true;
                        }
                        symbol
                    }
                    Some(existing)
                        if is_replaceable_by_method
                            && !self
                                .symbols
                                .symbol(existing)
                                .extras()
                                .is_replaceable_by_method =>
                    {
                        // A replaceable-by-method binding cannot replace
                        // an ordinary symbol: keep the existing one and
                        // do NOT add this declaration.
                        return existing;
                    }
                    Some(existing) if self.symbols.symbol(existing).flags.intersects(excludes) => {
                        if self
                            .symbols
                            .symbol(existing)
                            .extras()
                            .is_replaceable_by_method
                        {
                            let symbol = self.create_symbol(SymbolFlags::NONE, name);
                            self.table_mut(table).insert(name, symbol);
                            symbol
                        } else if !{
                            // tsgo declareSymbol (TypeScript 7.1): an assignment
                            // declaration merges with a variable in either order
                            // (tsc 6.0 only allowed a variable after an
                            // assignment; tsgo's PropertyExcludes now includes
                            // variables, so the other order matters too).
                            let existing_flags = self.symbols.symbol(existing).flags;
                            (includes.intersects(SymbolFlags::VARIABLE)
                                && existing_flags.intersects(SymbolFlags::ASSIGNMENT))
                                || (includes.intersects(SymbolFlags::ASSIGNMENT)
                                    && existing_flags.intersects(SymbolFlags::VARIABLE))
                        } {
                            self.report_duplicate(existing, node, includes, is_default_export);
                            // tsgo declareSymbolEx (binder/binder.go:279-285):
                            // an accessor that conflicts with a non-accessor or
                            // an accessor of the other kind marks the symbol as
                            // a full accessor, so every later declaration of the
                            // name conflicts as well.
                            let existing_accessors =
                                self.symbols.symbol(existing).flags & SymbolFlags::ACCESSOR;
                            if !existing_accessors.is_empty()
                                && existing_accessors != (includes & SymbolFlags::ACCESSOR)
                            {
                                self.symbols.symbol_mut(existing).flags |= SymbolFlags::ACCESSOR;
                            }
                            // The FRESH symbol is detached — the table
                            // keeps the original, so later duplicates
                            // keep conflicting against it.
                            self.create_symbol(SymbolFlags::NONE, name)
                        } else {
                            // JS var/assignment-declaration merge.
                            existing
                        }
                    }
                    Some(existing) => existing, // clean merge
                }
            }
        };

        self.add_declaration_to_symbol(symbol, node, includes);
        let symbol_parent = self.symbols.symbol(symbol).parent;
        match symbol_parent {
            Some(existing_parent) => {
                debug_assert!(
                    Some(existing_parent) == parent,
                    "Existing symbol parent should match new one"
                );
            }
            None => self.symbols.symbol_mut(symbol).parent = parent,
        }
        symbol
    }

    /// tsc moduleExportNameIsDefault(node.name) for an ExportSpecifier.
    fn export_specifier_name_is_default(&self, node: NodeId) -> bool {
        match &self.source.arena.node(node).data() {
            NodeData::ExportSpecifier(data) => data
                .name
                .is_some_and(|name| module_export_name_is_default(self.source, name)),
            _ => false,
        }
    }

    /// tsc-port: addDeclarationToSymbol @6.0.3
    /// tsc-hash: b4e0085a801d7f096cc88364fcea1a1e90f84f85df7658320276ff034e9368ad
    /// tsc-span: _tsc.js:42517-42533
    ///
    /// The members/exports table-creation arms are existence-only in
    /// tsc (tables here always exist, see symbols.rs).
    pub fn add_declaration_to_symbol(
        &mut self,
        symbol: SymbolId,
        node: NodeId,
        symbol_flags: SymbolFlags,
    ) {
        let sym = self.symbols.symbol_mut(symbol);
        sym.flags |= symbol_flags;
        self.node_symbol.insert(node, symbol);
        // appendIfUnique. For a new symbol the list is empty and
        // const_enum_only_module cannot be set. Keep the same record
        // borrowed across the node map write and the first append.
        if !sym.try_add_first_declaration(node) {
            if !sym.declarations().contains(&node) {
                self.symbols.push_declaration(symbol, node);
            }
            let sym = self.symbols.symbol_mut(symbol);
            if sym
                .flags
                .intersects(SymbolFlags::FUNCTION | SymbolFlags::CLASS | SymbolFlags::REGULAR_ENUM)
                && sym.extras().const_enum_only_module == Some(true)
            {
                sym.extras_mut().const_enum_only_module = Some(false);
            }
        }
        if symbol_flags.intersects(SymbolFlags::VALUE) {
            self.set_value_declaration(symbol, node);
        }
    }

    /// tsc-port: setValueDeclaration @6.0.3
    /// tsc-hash: a59d9538fb29e56c3a8225e23c78e2a2c0e3570f1bbc442be1dcc2ed93436dac
    /// tsc-span: _tsc.js:15190-15195
    pub(crate) fn set_value_declaration(&mut self, symbol: SymbolId, node: NodeId) {
        let value_declaration = self.symbols.symbol(symbol).value_declaration;
        let replace = match value_declaration {
            None => true,
            Some(value_declaration) => {
                let node_ambient = crate::node_util::node_flags(self.source, node)
                    .intersects(tsc_types::NodeFlags::AMBIENT);
                let value_ambient = crate::node_util::node_flags(self.source, value_declaration)
                    .intersects(tsc_types::NodeFlags::AMBIENT);
                let in_js = self.is_in_js_file();
                (!(node_ambient && !in_js && !value_ambient)
                    && (is_assignment_declaration(self.source, value_declaration)
                        && !is_assignment_declaration(self.source, node)))
                    || (kind_of(self.source, value_declaration) != kind_of(self.source, node)
                        && is_effective_module_declaration(self.source, value_declaration))
            }
        };
        if replace {
            self.symbols.symbol_mut(symbol).value_declaration = Some(node);
        }
    }

    /// tsc-port: getDeclarationName @6.0.3
    /// tsc-hash: d2af29f322058fe2e4f4a1064734eea28f25a726f6cbbbd5d8e19bf6d8dbd4bd
    /// tsc-span: _tsc.js:42534-42598
    ///
    /// JS-only: the BinaryExpression module.exports arm.
    pub fn get_declaration_name(&mut self, node: NodeId) -> Option<EscapedName> {
        if kind_of(self.source, node) == SyntaxKind::ExportAssignment {
            let is_export_equals = match &self.source.arena.node(node).data() {
                NodeData::ExportAssignment(data) => data.is_export_equals.unwrap_or(false),
                _ => false,
            };
            return Some(EscapedName::internal(if is_export_equals {
                InternalSymbolName::EXPORT_EQUALS
            } else {
                InternalSymbolName::DEFAULT
            }));
        }
        if let Some(name) = crate::assignment::get_assignment_declaration_name(self.source, node) {
            return get_escaped_text_of_identifier_or_literal(self.source, name);
        }
        if let Some(name) = get_name_of_declaration(self.source, node) {
            if is_ambient_module(self.source, node) {
                let module_name =
                    get_text_of_identifier_or_literal(self.source, name).unwrap_or_default();
                if is_global_scope_augmentation(self.source, node) {
                    return Some(EscapedName::internal(InternalSymbolName::GLOBAL));
                }
                // tsgo (binder.go:309-314): a pattern module with an import
                // attributes type has a name of its own, numbered by the
                // attributes node (internal: `__`, as user names escape a
                // leading `__`); the checker merges the ones whose types are
                // identical.
                let attributes = match &self.source.arena.node(node).data() {
                    NodeData::ModuleDeclaration(data) => data.attributes,
                    _ => None,
                };
                if let Some(attributes) = attributes {
                    if matches!(
                        crate::node_util::try_parse_pattern(module_name.as_js()),
                        Some(crate::node_util::ParsedPattern::Wildcard { .. })
                    ) {
                        let mut text = JsString::from("__\"");
                        text.push_js(module_name.as_js());
                        text.push_str("\"pattern@");
                        text.push_str(&attributes.index().to_string());
                        return Some(EscapedName::from_escaped_value(text));
                    }
                }
                return Some(EscapedName::quoted_module(module_name.as_js()));
            }
            if kind_of(self.source, name) == SyntaxKind::ComputedPropertyName {
                let name_expression = match &self.source.arena.node(name).data() {
                    NodeData::ComputedPropertyName(data) => data.expression?,
                    _ => return None,
                };
                if is_string_or_numeric_literal_like(self.source, name_expression) {
                    return literal_text_of(self.source, name_expression)
                        .map(escape_leading_underscores);
                }
                if is_signed_numeric_literal(self.source, name_expression) {
                    let NodeData::PrefixUnaryExpression(data) =
                        &self.source.arena.node(name_expression).data()
                    else {
                        return None;
                    };
                    let token = match data.operator {
                        SyntaxKind::PlusToken => "+",
                        SyntaxKind::MinusToken => "-",
                        _ => return None,
                    };
                    let operand_text = data
                        .operand
                        .and_then(|operand| literal_text_of(self.source, operand))?;
                    let mut text = JsString::from(token);
                    text.push_js(operand_text);
                    return Some(EscapedName::from_escaped_value(text));
                }
                debug_assert!(
                    false,
                    "Only computed properties with literal names have declaration names"
                );
                return None;
            }
            if kind_of(self.source, name) == SyntaxKind::PrivateIdentifier {
                let containing_class = get_containing_class(self.source, node)?;
                let class_symbol = self.node_symbol.get(&containing_class).copied()?;
                let escaped_text = match &self.source.arena.node(name).data() {
                    NodeData::PrivateIdentifier(data) => data.escaped_text,
                    _ => return None,
                };
                // tsc getSymbolNameForPrivateIdentifier (_tsc.js 15905).
                let id = self.get_symbol_id(class_symbol);
                return Some(EscapedName::from_escaped_value(
                    format!("__#{id}@{escaped_text}").into(),
                ));
            }
            if kind_of(self.source, name) == SyntaxKind::JsxNamespacedName {
                return get_escaped_text_of_jsx_namespaced_name(self.source, name);
            }
            return if is_property_name_literal(self.source, name) {
                get_escaped_text_of_identifier_or_literal(self.source, name)
            } else {
                None
            };
        }
        match kind_of(self.source, node) {
            SyntaxKind::Constructor => Some(EscapedName::internal(InternalSymbolName::CONSTRUCTOR)),
            SyntaxKind::FunctionType | SyntaxKind::CallSignature | SyntaxKind::JSDocSignature => {
                Some(EscapedName::internal(InternalSymbolName::CALL))
            }
            SyntaxKind::JSDocFunctionType => Some(EscapedName::internal(
                if is_jsdoc_construct_signature(self.source, node) {
                    InternalSymbolName::NEW
                } else {
                    InternalSymbolName::CALL
                },
            )),
            SyntaxKind::ConstructorType | SyntaxKind::ConstructSignature => {
                Some(EscapedName::internal(InternalSymbolName::NEW))
            }
            SyntaxKind::Parameter => {
                let parent = parent_of(self.source, node)?;
                let NodeData::JSDocFunctionType(data) = &self.source.arena.node(parent).data()
                else {
                    return None;
                };
                let index = data.parameters.and_then(|parameters| {
                    self.source
                        .arena
                        .node_array(parameters)
                        .nodes
                        .iter()
                        .position(|&parameter| parameter == node)
                })?;
                Some(EscapedName::from_identifier_escaped_text(&format!(
                    "arg{index}"
                )))
            }
            SyntaxKind::IndexSignature => Some(EscapedName::internal(InternalSymbolName::INDEX)),
            SyntaxKind::ExportDeclaration => {
                Some(EscapedName::internal(InternalSymbolName::EXPORT_STAR))
            }
            SyntaxKind::SourceFile => {
                Some(EscapedName::internal(InternalSymbolName::EXPORT_EQUALS))
            }
            SyntaxKind::BinaryExpression
                if crate::assignment::get_assignment_declaration_kind(self.source, node)
                    == crate::assignment::AssignmentDeclarationKind::ModuleExports =>
            {
                Some(EscapedName::internal(InternalSymbolName::EXPORT_EQUALS))
            }
            _ => None,
        }
    }

    /// tsc getDisplayName (42599).
    fn get_display_name(&mut self, node: NodeId) -> JsString {
        if let Some(name) = crate::node_util::name_field_of(self.source, node) {
            return declaration_name_to_string(self.source, Some(name)).into();
        }
        match self.get_declaration_name(node) {
            Some(name) => unescape_leading_underscores(name).to_owned(),
            None => declaration_name_to_string(self.source, None).into(),
        }
    }

    /// The conflict block inside declareSymbol (42621-42663): message
    /// selection between 2300/2451/2567/2528 and the relatedInformation
    /// wiring.
    fn report_duplicate(
        &mut self,
        existing: SymbolId,
        node: NodeId,
        includes: SymbolFlags,
        is_default_export: bool,
    ) {
        let existing_flags = self.symbols.symbol(existing).flags;
        let mut message: &'static DiagnosticMessage =
            if existing_flags.intersects(SymbolFlags::BLOCK_SCOPED_VARIABLE) {
                &diagnostics::Cannot_redeclare_block_scoped_variable_0
            } else {
                &diagnostics::Duplicate_identifier_0
            };
        let mut message_needs_name = true;
        if existing_flags.intersects(SymbolFlags::ENUM) || includes.intersects(SymbolFlags::ENUM) {
            message = &diagnostics::Enum_declarations_can_only_merge_with_namespace_or_other_enum_declarations;
            message_needs_name = false;
        }

        let mut multiple_default_exports = false;
        if !self.symbols.symbol(existing).declarations().is_empty() {
            let is_unnamed_default = kind_of(self.source, node) == SyntaxKind::ExportAssignment
                && !matches!(
                    &self.source.arena.node(node).data(),
                    NodeData::ExportAssignment(data) if data.is_export_equals == Some(true)
                );
            if is_default_export || is_unnamed_default {
                message = &diagnostics::A_module_cannot_have_multiple_default_exports;
                message_needs_name = false;
                multiple_default_exports = true;
            }
        }

        let mut related_information: Vec<RelatedInfo> = Vec::new();
        if kind_of(self.source, node) == SyntaxKind::TypeAliasDeclaration {
            let (type_node, alias_name) = match &self.source.arena.node(node).data() {
                NodeData::TypeAliasDeclaration(data) => (data.r#type, data.name),
                _ => (None, None),
            };
            if node_is_missing(self.source, type_node)
                && has_syntactic_modifier(self.source, node, ModifierFlags::EXPORT)
                && existing_flags
                    .intersects(SymbolFlags::ALIAS | SymbolFlags::TYPE | SymbolFlags::NAMESPACE)
            {
                let escaped = alias_name
                    .and_then(|name| match &self.source.arena.node(name).data() {
                        NodeData::Identifier(data) => Some(data.escaped_text),
                        _ => None,
                    })
                    .unwrap_or_default();
                let suggestion =
                    format!("export type {{ {} }}", escaped.unescape().to_string_lossy());
                related_information.push(self.related_for_node(
                    node,
                    &diagnostics::Did_you_mean_0,
                    &[&suggestion],
                ));
            }
        }

        let declaration_name_node = get_name_of_declaration(self.source, node).unwrap_or(node);
        let prior_declarations = self.symbols.symbol(existing).declaration_list();
        for (index, &declaration) in prior_declarations.iter().enumerate() {
            let decl = get_name_of_declaration(self.source, declaration).unwrap_or(declaration);
            let mut diag = if message_needs_name {
                let display = self.get_display_name(declaration);
                self.diagnostic_for_node(decl, message, &[&display])
            } else {
                self.diagnostic_for_node(decl, message, &[])
            };
            if multiple_default_exports {
                let related_message: &'static DiagnosticMessage = if index == 0 {
                    &diagnostics::Another_export_default_is_here
                } else {
                    &diagnostics::and_here
                };
                diag.related.push(self.related_for_node(
                    declaration_name_node,
                    related_message,
                    &[],
                ));
            }
            self.bind_diagnostics.push(diag);
            if multiple_default_exports {
                related_information.push(self.related_for_node(
                    decl,
                    &diagnostics::The_first_export_default_is_here,
                    &[],
                ));
            }
        }
        let mut diag = if message_needs_name {
            let display = self.get_display_name(node);
            self.diagnostic_for_node(declaration_name_node, message, &[&display])
        } else {
            self.diagnostic_for_node(declaration_name_node, message, &[])
        };
        diag.related.extend(related_information);
        self.bind_diagnostics.push(diag);
    }

    fn to_utf16(&self, byte: usize) -> u32 {
        self.source
            .positions()
            .byte_to_utf16(byte as u32)
            .expect("binder diagnostic offsets are UTF-8 scalar boundaries")
    }

    /// tsc createDiagnosticForNode(InSourceFile): span from
    /// getErrorSpanForNode, positions in UTF-16.
    pub fn diagnostic_for_node(
        &self,
        node: NodeId,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) -> Diagnostic {
        let (start, end) = get_error_span_for_node(self.source, node);
        let args: Vec<JsString> = args
            .iter()
            .map(|arg| arg.diagnostic_value().to_owned())
            .collect();
        let start_utf16 = self.to_utf16(start);
        let end_utf16 = self.to_utf16(end);
        Diagnostic::new_js(
            Some(self.source.file_name.clone()),
            Some(start_utf16),
            Some(end_utf16.saturating_sub(start_utf16)),
            MessageChain::new_js(message, &args),
        )
    }

    fn related_for_node(
        &self,
        node: NodeId,
        message: &'static DiagnosticMessage,
        args: &[&dyn DiagnosticArgument],
    ) -> RelatedInfo {
        let diag = self.diagnostic_for_node(node, message, args);
        RelatedInfo {
            file_name: diag.file_name,
            start: diag.start,
            length: diag.length,
            message: diag.message,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PrivateNameSerialRelocation {
    old: IdentityRange,
    new: IdentityRange,
}

impl PrivateNameSerialRelocation {
    fn serial(&self, value: &mut u32) -> Result<(), IdentityError> {
        if self.old.len() != self.new.len() {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "private-name relocation ranges have different lengths",
            });
        }
        let offset = value
            .checked_sub(self.old.start())
            .filter(|offset| *offset < self.old.len())
            .ok_or(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "private-name serial is outside its source lease",
            })?;
        *value = self
            .new
            .start()
            .checked_add(offset)
            .ok_or(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "private-name serial relocation overflowed",
            })?;
        Ok(())
    }

    fn name(&self, value: &mut EscapedName) -> Result<bool, IdentityError> {
        let Some(rest) = value.as_js().strip_prefix("__#") else {
            return Ok(false);
        };
        let Some((digits, suffix)) = rest.split_once("@") else {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "mangled private name has no @ delimiter",
            });
        };
        if digits.is_empty() || !digits.as_bytes().iter().all(u8::is_ascii_digit) {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "mangled private name has an invalid serial",
            });
        }
        let mut serial = digits
            .as_str()
            .expect("private-name serial is ASCII digits")
            .parse::<u32>()
            .map_err(|_| IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "mangled private-name serial exceeds u32",
            })?;
        self.serial(&mut serial)?;
        let mut renamed = JsString::from(format!("__#{serial}@"));
        renamed.push_js(suffix);
        *value = EscapedName::from_escaped_value(renamed);
        Ok(true)
    }
}

impl BinderWorker<'_> {
    /// Declared completeness boundary for published bind identity. The
    /// exhaustive destructure makes every new BinderWorker field a compile-time
    /// relocation review item.
    fn apply_declared_identity_relocation(
        &mut self,
        symbol_relocation: SymbolIdentityRelocation,
        serial_relocation: PrivateNameSerialRelocation,
        symbol_lease: IdentityLease,
        serial_lease: IdentityLease,
    ) -> Result<(), IdentityError> {
        let Self {
            source: _,
            in_js_file: _,
            common_js_module_indicator: _,
            symbols,
            node_symbol,
            node_local_symbol,
            locals,
            bind_diagnostics: _,
            classifiable_names,
            assigned_symbol_ids,
            private_name_serial_base,
            next_symbol_id,
            private_name_serial_lease,
            container: _,
            this_parent_container: _,
            block_scope_container: _,
            expando_assignments: _,
            last_container: _,
            next_container: _,
            pattern_ambient_modules,
            flow: _,
            unreachable_flow: _,
            current_flow: _,
            current_break_target: _,
            current_continue_target: _,
            current_return_target: _,
            current_true_target: _,
            current_false_target: _,
            current_exception_target: _,
            pre_switch_case_flow: _,
            node_flow: _,
            node_end_flow: _,
            node_return_flow: _,
            node_flow_when_true: _,
            node_flow_when_false: _,
            possibly_exhaustive: _,
            node_fallthrough_flow: _,
            active_label_list: _,
            active_label_buffers: _,
            seen_this_keyword: _,
            in_assignment_pattern: _,
            has_explicit_return: _,
            in_return_position: _,
            has_flow_effects: _,
            emit_flags: _,
            delayed_type_aliases: _,
            js_doc_imports: _,
            tree_claim: _,
        } = self;

        BindIdentityFields {
            symbols,
            node_symbol: &mut node_symbol.slots,
            node_local_symbol,
            locals,
            classifiable_names,
            assigned_symbol_ids,
            private_name_serial_base,
            next_symbol_id,
            private_name_serial_lease,
            pattern_ambient_modules,
        }
        .relocate(
            symbol_relocation,
            serial_relocation,
            symbol_lease,
            serial_lease,
        )
    }
}

/// Both a live worker and an owned completed bind relocate the same fields.
struct BindIdentityFields<'a> {
    symbols: &'a mut SymbolArena,
    node_symbol: &'a mut [NodeSlot<SymbolId>],
    node_local_symbol: &'a mut FxHashMap<NodeId, SymbolId>,
    locals: &'a mut FxHashMap<NodeId, SymbolTable>,
    classifiable_names: &'a mut EscapedNameSet,
    assigned_symbol_ids: &'a mut FxHashMap<SymbolId, u32>,
    private_name_serial_base: &'a mut u32,
    next_symbol_id: &'a mut u32,
    private_name_serial_lease: &'a mut Option<IdentityLease>,
    pattern_ambient_modules: &'a mut Vec<(JsString, JsString, SymbolId)>,
}

impl BindIdentityFields<'_> {
    fn relocate(
        self,
        symbol_relocation: SymbolIdentityRelocation,
        serial_relocation: PrivateNameSerialRelocation,
        symbol_lease: IdentityLease,
        serial_lease: IdentityLease,
    ) -> Result<(), IdentityError> {
        let Self {
            symbols,
            node_symbol,
            node_local_symbol,
            locals,
            classifiable_names,
            assigned_symbol_ids,
            private_name_serial_base,
            next_symbol_id,
            private_name_serial_lease,
            pattern_ambient_modules,
        } = self;

        if private_name_serial_lease.is_some() {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "binder is already identity-owned",
            });
        }

        symbols.apply_identity_relocation(symbol_relocation, symbol_lease)?;
        // A source without private names leased no serials: nothing to
        // move, so the per-symbol name and per-table key scans are skipped.
        let has_private_serials = !serial_relocation.old.is_empty();
        if has_private_serials {
            for symbol in symbols.symbols_mut() {
                serial_relocation.name(&mut symbol.escaped_name)?;
                for table in symbol.tables_mut() {
                    if !table.is_empty() {
                        relocate_private_table_keys(Arc::make_mut(table), &serial_relocation)?;
                    }
                }
            }
        }
        // A relocation is a range shift of every id, independent of the
        // order the entries are visited in, so the maps are rewritten in
        // place (no key list, no sort).
        node_symbol
            .iter_mut()
            .filter_map(|slot| slot.0.as_mut())
            .try_for_each(|symbol| symbol_relocation.symbol(symbol))?;
        node_local_symbol
            .values_mut()
            .try_for_each(|symbol| symbol_relocation.symbol(symbol))?;
        if has_private_serials {
            locals.values_mut().try_for_each(|table| {
                relocate_symbol_table(table, &symbol_relocation, &serial_relocation)
            })?;
        } else {
            locals
                .values_mut()
                .try_for_each(|table| relocate_symbol_table_values(table, &symbol_relocation))?;
        }

        let old_assigned = std::mem::take(assigned_symbol_ids);
        assigned_symbol_ids.reserve(old_assigned.len());
        old_assigned
            .into_iter()
            .try_for_each(|(mut symbol, mut serial)| {
                symbol_relocation.symbol(&mut symbol)?;
                serial_relocation.serial(&mut serial)?;
                if assigned_symbol_ids.insert(symbol, serial).is_some() {
                    return Err(IdentityError::InvalidLease {
                        space: IdentitySpace::Symbol,
                        detail: "symbol relocation duplicated an assigned-serial key",
                    });
                }
                Ok(())
            })?;

        if classifiable_names
            .iter()
            .any(|name| name.starts_with("__#"))
        {
            let old_names = std::mem::take(classifiable_names);
            classifiable_names.reserve(old_names.len());
            for mut name in old_names {
                serial_relocation.name(&mut name)?;
                if !classifiable_names.insert(name) {
                    return Err(IdentityError::InvalidLease {
                        space: IdentitySpace::PrivateNameSerial,
                        detail: "private-name relocation duplicated a classifiable name",
                    });
                }
            }
        }
        for (_, _, symbol) in pattern_ambient_modules {
            symbol_relocation.symbol(symbol)?;
        }

        *private_name_serial_base = serial_relocation.new.start();
        *next_symbol_id = serial_relocation.new.end();
        *private_name_serial_lease = Some(serial_lease);
        Ok(())
    }
}

impl BindData {
    /// Finish an overflowing task bind at the ordinary driver's ordered
    /// allocation point, without repeating the source walk or claiming its
    /// tree a second time. All original reservations must remain pinned.
    pub fn relocate_into_identity_domain(
        &mut self,
        source: &SourceFile,
        domain: &IdentityDomain,
    ) -> Result<(), IdentityError> {
        if !source.identity_owned_by(domain) {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Node,
                detail: "bound source and bind identities would use different domains",
            });
        }
        let symbol_count =
            u32::try_from(self.symbols.len()).map_err(|_| IdentityError::Exhausted {
                space: IdentitySpace::Symbol,
                requested: u32::MAX,
                limit: TRANSIENT_SYMBOL_BIT,
            })?;
        let serial_count = self
            .next_symbol_id
            .checked_sub(self.private_name_serial_base)
            .ok_or(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "private-name serial counter precedes its base",
            })?;
        let (symbol_lease, serial_lease) = bind_leases(domain.lease_batch(&[
            (IdentitySpace::Symbol, symbol_count),
            (IdentitySpace::PrivateNameSerial, serial_count),
        ])?)?;
        let symbol_relocation = self.symbols.identity_relocation(&symbol_lease)?;
        validate_serial_lease(
            &serial_lease,
            self.private_name_serial_base,
            self.next_symbol_id,
            false,
        )?;
        let serial_relocation = PrivateNameSerialRelocation {
            old: IdentityRange::new(self.private_name_serial_base, self.next_symbol_id),
            new: serial_lease.range(),
        };
        // Exhaustive for the same reason as the worker's relocation boundary.
        let Self {
            common_js_module_indicator: _,
            symbols,
            node_symbol,
            node_local_symbol,
            locals,
            bind_diagnostics: _,
            classifiable_names,
            assigned_symbol_ids,
            private_name_serial_base,
            next_symbol_id,
            private_name_serial_lease,
            next_container: _,
            pattern_ambient_modules,
            flow: _,
            unreachable_flow: _,
            node_flow: _,
            node_end_flow: _,
            node_return_flow: _,
            node_flow_when_true: _,
            node_flow_when_false: _,
            possibly_exhaustive: _,
            node_fallthrough_flow: _,
            emit_flags: _,
            _tree_claim: _,
        } = self;
        BindIdentityFields {
            symbols,
            node_symbol: node_symbol.slots.records_mut(),
            node_local_symbol,
            locals,
            classifiable_names,
            assigned_symbol_ids,
            private_name_serial_base,
            next_symbol_id,
            private_name_serial_lease,
            pattern_ambient_modules,
        }
        .relocate(
            symbol_relocation,
            serial_relocation,
            symbol_lease,
            serial_lease,
        )
    }
}

fn bind_leases(
    leases: Vec<IdentityLease>,
) -> Result<(IdentityLease, IdentityLease), IdentityError> {
    let mut symbol = None;
    let mut serial = None;
    for lease in leases {
        match lease.space() {
            IdentitySpace::Symbol => symbol = Some(lease),
            IdentitySpace::PrivateNameSerial => serial = Some(lease),
            space => {
                return Err(IdentityError::InvalidLease {
                    space,
                    detail: "bind publication received a non-bind lease",
                });
            }
        }
    }
    Ok((
        symbol.ok_or(IdentityError::ReservationMismatch)?,
        serial.ok_or(IdentityError::ReservationMismatch)?,
    ))
}

fn validate_serial_lease(
    lease: &IdentityLease,
    old_start: u32,
    old_end: u32,
    require_same_base: bool,
) -> Result<(), IdentityError> {
    if lease.space() != IdentitySpace::PrivateNameSerial {
        return Err(IdentityError::InvalidLease {
            space: IdentitySpace::PrivateNameSerial,
            detail: "binder received a non-private-name lease",
        });
    }
    if lease.range().len() != old_end - old_start {
        return Err(IdentityError::InvalidLease {
            space: IdentitySpace::PrivateNameSerial,
            detail: "private-name lease length differs from the assigned serial count",
        });
    }
    if require_same_base && lease.range().start() != old_start {
        return Err(IdentityError::InvalidLease {
            space: IdentitySpace::PrivateNameSerial,
            detail: "direct-construction serial lease base differs from the binder seed",
        });
    }
    Ok(())
}

fn relocate_symbol_table(
    table: &mut SymbolTable,
    symbol_relocation: &SymbolIdentityRelocation,
    serial_relocation: &PrivateNameSerialRelocation,
) -> Result<(), IdentityError> {
    relocate_symbol_table_values(table, symbol_relocation)?;
    relocate_private_table_keys(table, serial_relocation)
}

fn relocate_private_table_keys(
    table: &mut SymbolTable,
    serial_relocation: &PrivateNameSerialRelocation,
) -> Result<(), IdentityError> {
    if !table.keys().any(|name| name.starts_with("__#")) {
        return Ok(());
    }
    let old_table = std::mem::take(table);
    table.reserve_declarations(old_table.len());
    for (mut name, symbol) in old_table {
        serial_relocation.name(&mut name)?;
        if table.insert(name, symbol).is_some() {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::PrivateNameSerial,
                detail: "private-name relocation duplicated a symbol-table key",
            });
        }
    }
    Ok(())
}

/// tsc isAssignmentDeclaration (_tsc.js 14964).
pub fn is_assignment_declaration(source: &SourceFile, id: NodeId) -> bool {
    matches!(
        kind_of(source, id),
        SyntaxKind::BinaryExpression
            | SyntaxKind::PropertyAccessExpression
            | SyntaxKind::ElementAccessExpression
            | SyntaxKind::Identifier
            | SyntaxKind::CallExpression
    )
}

/// tsc isEffectiveModuleDeclaration (_tsc.js 13722).
pub fn is_effective_module_declaration(source: &SourceFile, id: NodeId) -> bool {
    matches!(
        kind_of(source, id),
        SyntaxKind::ModuleDeclaration | SyntaxKind::Identifier
    )
}

impl BinderWorker<'_> {
    /// Publish the completed result and discard all temporary worker state.
    /// The exhaustive move is deliberate: adding a field to `BinderWorker` forces
    /// an explicit decision about whether it belongs in `BindData` or remains
    /// worker-local.
    pub fn into_bind_data(self) -> BindData {
        let Self {
            source: _,
            in_js_file: _,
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
            private_name_serial_lease,
            container: _,
            this_parent_container: _,
            block_scope_container: _,
            expando_assignments: _,
            last_container: _,
            next_container,
            pattern_ambient_modules,
            flow,
            unreachable_flow,
            current_flow: _,
            current_break_target: _,
            current_continue_target: _,
            current_return_target: _,
            current_true_target: _,
            current_false_target: _,
            current_exception_target: _,
            pre_switch_case_flow: _,
            node_flow,
            node_end_flow,
            node_return_flow,
            node_flow_when_true,
            node_flow_when_false,
            possibly_exhaustive,
            node_fallthrough_flow,
            active_label_list: _,
            active_label_buffers: _,
            seen_this_keyword: _,
            in_assignment_pattern: _,
            has_explicit_return: _,
            in_return_position: _,
            has_flow_effects: _,
            emit_flags,
            delayed_type_aliases: _,
            js_doc_imports: _,
            tree_claim,
        } = self;
        let mut flow = flow;
        flow.freeze();
        flow.rehome();
        if symbols.identity_lease().is_some() {
            flow.resolve_declaration_symbols(&node_symbol);
        }
        BindData {
            common_js_module_indicator,
            symbols,
            node_symbol: node_symbol.pack(),
            node_local_symbol,
            locals: kept_locals(locals),
            bind_diagnostics,
            classifiable_names,
            assigned_symbol_ids,
            private_name_serial_base,
            next_symbol_id,
            private_name_serial_lease,
            next_container,
            pattern_ambient_modules,
            flow,
            unreachable_flow,
            node_flow,
            node_end_flow,
            node_return_flow,
            node_flow_when_true,
            node_flow_when_false,
            possibly_exhaustive,
            node_fallthrough_flow,
            emit_flags,
            _tree_claim: tree_claim,
        }
    }
}

/// Exactly the six bits tsc's binder sets and clears in node.flags.
const BINDER_NODE_FLAG_MASK: i32 = NodeFlags::EXPORT_CONTEXT.bits()
    | NodeFlags::CONTAINS_THIS.bits()
    | NodeFlags::HAS_IMPLICIT_RETURN.bits()
    | NodeFlags::HAS_EXPLICIT_RETURN.bits()
    | NodeFlags::HAS_ASYNC_FUNCTIONS.bits()
    | NodeFlags::UNREACHABLE.bits();

/// Bit 31 is free in the parser's flags layout. A locals lookup can test
/// this marker in the record before routing to the file's locals map. It
/// is masked by flags_of and is absent from the tsgo wire flag mapping.
const HAS_LOCALS: i32 = i32::MIN;
const _: () = assert!(BINDER_NODE_FLAG_MASK & HAS_LOCALS == 0);

/// tsc `node.flags` of a published, bound node, excluding the private marker.
#[inline(always)]
pub fn published_node_flags(node: NodeId) -> NodeFlags {
    NodeFlags::from_bits(tsc_syntax::published_node(node).flags & !HAS_LOCALS)
}

/// Whether a published, bound node has locals (`container.locals`).
#[inline(always)]
pub fn published_has_locals(node: NodeId) -> bool {
    tsc_syntax::published_node(node).flags & HAS_LOCALS != 0
}

/// Mutable scratch for a file during binding. After its last insertion
/// the binder packs the occupied slots into [`BoundNodeSymbols`].
#[derive(Clone, Debug, Default)]
pub struct DenseNodeMap<V>
where
    NodeSlot<V>: StoreRecord,
{
    base: u32,
    slots: Vec<NodeSlot<V>>,
    words: StoreVec<SymbolWord>,
}

/// One node's entry of a [`DenseNodeMap`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(transparent)]
pub struct NodeSlot<V>(Option<V>);

impl<V> Default for NodeSlot<V> {
    fn default() -> Self {
        Self(None)
    }
}

impl StoreRecord for NodeSlot<SymbolId> {
    const REGION: usize = tsc_store::claimed::NODE_SYMBOL_REGION;
}

#[derive(Clone, Copy, Debug, Default)]
struct SymbolWord {
    mask: u32,
    first: u32,
}

impl StoreRecord for SymbolWord {
    const REGION: usize = 4;
}

impl SymbolWord {
    const WIDTH: u32 = u32::BITS;

    #[inline(always)]
    fn position(self, node: NodeId) -> Option<u32> {
        let bit = 1u32 << (node.index() % Self::WIDTH);
        if self.mask & bit == 0 {
            return None;
        }
        Some(self.first + (self.mask & (bit - 1)).count_ones())
    }
}

/// A group that must be read from its own file. A group shared between
/// adjacent files never has a writer in the process-wide directory.
pub struct FileLocalSymbols;

/// The published `node.symbol`. Inside a source the bit preceding each
/// occupied slot gives its rank in the packed symbols. Partial groups
/// and a bind still held by its worker use the file's own map.
#[inline(always)]
pub fn published_node_symbol(node: NodeId) -> Result<Option<SymbolId>, FileLocalSymbols> {
    let word = *tsc_store::get::<SymbolWord>(node.index() / SymbolWord::WIDTH);
    if word.first == 0 {
        return Err(FileLocalSymbols);
    }
    Ok(word
        .position(node)
        .and_then(|p| tsc_store::get::<NodeSlot<SymbolId>>(p).0))
}

/// The occupied `node.symbol` entries, in node order. The directory owns
/// only complete groups. The two incomplete groups are local to this file
/// so no alignment or padding is needed in the syntax identity space.
#[derive(Clone, Debug)]
pub struct BoundNodeSymbols {
    base: u32,
    end: u32,
    first: u32,
    words: StoreVec<SymbolWord>,
    head: SymbolWord,
    tail: SymbolWord,
    slots: tsc_store::claimed::ClaimedSlice<NodeSlot<SymbolId>>,
}

impl DenseNodeMap<SymbolId> {
    pub(crate) fn pack(self) -> BoundNodeSymbols {
        let Self {
            base,
            mut slots,
            mut words,
        } = self;
        let end = base + slots.len() as u32;
        let width = SymbolWord::WIDTH;
        let first_group = base.div_ceil(width);
        let complete = (end / width).saturating_sub(first_group);
        if !words.is_published() {
            words.resize(complete as usize, SymbolWord::default());
        }
        assert_eq!(words.len(), complete as usize);

        // Compact in place. Bits are visited in increasing order, so the
        // write cursor cannot overtake the next slot we need to read.
        #[inline(always)]
        fn collect(
            slots: &mut [NodeSlot<SymbolId>],
            read: usize,
            write: &mut usize,
            len: usize,
            shift: u32,
        ) -> SymbolWord {
            let first = *write as u32;
            let mut mask = 0u32;
            if len == SymbolWord::WIDTH as usize {
                // A fixed-size, branch-free scan lets the optimizer build
                // the mask in parallel. Only copy occupied entries.
                let group = slots[read..]
                    .first_chunk::<{ SymbolWord::WIDTH as usize }>()
                    .unwrap();
                for (bit, slot) in group.iter().enumerate() {
                    mask |= u32::from(slot.0.is_some()) << bit;
                }
                let mut bits = mask;
                while bits != 0 {
                    let bit = bits.trailing_zeros() as usize;
                    slots[*write] = slots[read + bit];
                    *write += 1;
                    bits &= bits - 1;
                }
            } else {
                for bit in 0..len {
                    let value = slots[read + bit];
                    if value.0.is_some() {
                        mask |= 1 << bit;
                        slots[*write] = value;
                        *write += 1;
                    }
                }
            }
            SymbolWord {
                first,
                mask: mask << shift,
            }
        }

        let mut write = 0;
        let mut read = ((base.wrapping_neg() % width) as usize).min(slots.len());
        let mut head = collect(&mut slots, 0, &mut write, read, base % width);
        for word in &mut *words {
            *word = collect(&mut slots, read, &mut write, width as usize, 0);
            read += width as usize;
        }
        let remainder = slots.len() - read;
        let mut tail = collect(&mut slots, read, &mut write, remainder, 0);

        let slots = tsc_store::claimed::ClaimedSlice::new(&slots[..write]);
        // Zero is reserved for unpublished directory words. If the
        // entire file is empty no bit can cause a slot load.
        let first = slots.position().unwrap_or(1);
        head.first += first;
        tail.first += first;
        for word in &mut *words {
            word.first += first;
        }
        BoundNodeSymbols {
            base,
            end,
            first,
            words,
            head,
            tail,
            slots,
        }
    }
}

impl BoundNodeSymbols {
    pub fn get(&self, node: &NodeId) -> Option<&SymbolId> {
        if !(self.base..self.end).contains(&node.index()) {
            return None;
        }
        let group = node.index() / SymbolWord::WIDTH;
        let start = self.base.div_ceil(SymbolWord::WIDTH);
        let word = if group < start {
            self.head
        } else {
            self.words
                .get((group - start) as usize)
                .copied()
                .unwrap_or(self.tail)
        };
        self.slots.records()[(word.position(*node)? - self.first) as usize]
            .0
            .as_ref()
    }

    pub fn contains_key(&self, node: &NodeId) -> bool {
        self.get(node).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (NodeId, SymbolId)> + '_ {
        (self.base..self.end).filter_map(|index| {
            let id = NodeId::new(index);
            self.get(&id).copied().map(|symbol| (id, symbol))
        })
    }

    fn published_spans(&self, spans: &mut Vec<(usize, usize)>) {
        spans.extend(self.words.published_span());
        spans.extend(self.slots.published_span());
    }

    fn heap_capacity_bytes(&self) -> usize {
        self.words.heap_capacity_bytes() + self.slots.heap_capacity_bytes()
    }

    pub fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(&*self.words) + std::mem::size_of_val(self.slots.records())
    }
}

impl std::ops::Index<&NodeId> for BoundNodeSymbols {
    type Output = SymbolId;
    fn index(&self, node: &NodeId) -> &SymbolId {
        self.get(node).expect("node carries an entry")
    }
}

impl PartialEq for BoundNodeSymbols {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base && self.iter().eq(other.iter())
    }
}

impl PartialEq<NodeSymbolMap> for BoundNodeSymbols {
    fn eq(&self, other: &NodeSymbolMap) -> bool {
        self.base == other.base && self.iter().eq(other.iter())
    }
}

/// tsc `node.flowNode` of a published, bound node, from its slot alone:
/// `Err(FlowInOverflow)` when the flow is kept in the file's
/// [`NodeFlowMap`] overflow instead (see [`NodeFlowSlot`]).
#[inline(always)]
pub fn published_node_flow(node: NodeId) -> Result<Option<crate::flow::FlowId>, FlowInOverflow> {
    tsc_store::get::<NodeFlowSlot>(node.position()).flow()
}

/// A [`NodeFlowSlot`] whose flow is kept in the file's overflow map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowInOverflow;

/// tsc `node.symbol`: the declaring symbol of a node.
pub type NodeSymbolMap = DenseNodeMap<SymbolId>;

/// tsc `node.flowNode`: the flow node current when a reference, statement
/// or function expression was bound. Roughly every identifier in a flow
/// container carries one, so the dense form also replaces the largest of
/// the binder's per-file hash maps.
///
/// One two-byte slot per node of the file (in the store at the node's
/// position for a published tree). A file's flow ids are its own, so a slot
/// holds the flow's position whenever the file has fewer than
/// `NodeFlowSlot::OVERFLOW` flow nodes; a later flow of a larger file is
/// kept in `overflow` and its slot says so.
#[derive(Clone, Debug, Default)]
pub struct NodeFlowMap {
    base: u32,
    slots: StoreVec<NodeFlowSlot>,
    overflow: FxHashMap<NodeId, crate::flow::FlowId>,
}

/// One node's entry of a [`NodeFlowMap`]: 0 for no flow node, the flow's
/// position (`FlowId::position`) below `OVERFLOW`, or `OVERFLOW` for a flow
/// kept in the map's overflow.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(transparent)]
pub struct NodeFlowSlot(u16);

impl StoreRecord for NodeFlowSlot {
    const REGION: usize = 5;
}

impl NodeFlowSlot {
    const OVERFLOW: u16 = u16::MAX;

    #[inline(always)]
    fn flow(self) -> Result<Option<crate::flow::FlowId>, FlowInOverflow> {
        match self.0 {
            Self::OVERFLOW => Err(FlowInOverflow),
            position => Ok(crate::flow::FlowId::from_position(u32::from(position))),
        }
    }
}

impl NodeFlowMap {
    /// Where the published slots are (`StoreVec::published_span`).
    pub fn published_span(&self) -> Option<(usize, usize)> {
        self.slots.published_span()
    }

    /// The empty map of `arena`'s nodes: in the store at their positions for
    /// a published tree, where a Program reads it.
    pub fn for_tree(arena: &NodeArena) -> Self {
        Self {
            base: arena.node_base(),
            slots: if arena.is_published() {
                StoreVec::claim(arena.node_base() + 1, arena.len() as u32)
            } else {
                let mut slots = StoreVec::with_capacity(arena.len());
                slots.resize(arena.len(), NodeFlowSlot::default());
                slots
            },
            overflow: FxHashMap::default(),
        }
    }

    /// Bytes this map owns, for memory accounting.
    pub fn heap_bytes(&self) -> usize {
        self.slots.capacity() * std::mem::size_of::<NodeFlowSlot>()
            + self.overflow.capacity() * (std::mem::size_of::<(NodeId, crate::flow::FlowId)>() + 1)
    }

    fn slot(&self, node: &NodeId) -> Option<usize> {
        node.index()
            .checked_sub(self.base)
            .map(|offset| offset as usize)
    }

    pub fn get(&self, node: &NodeId) -> Option<crate::flow::FlowId> {
        let slot = *self.slots.get(self.slot(node)?)?;
        slot.flow()
            .unwrap_or_else(|FlowInOverflow| self.overflow.get(node).copied())
    }

    /// Set `node`'s flow node, replacing any it had.
    pub fn insert(&mut self, node: NodeId, flow: crate::flow::FlowId) {
        let index = self
            .slot(&node)
            .expect("a bound node belongs to the bind's own arena");
        if index >= self.slots.len() {
            self.slots.resize(index + 1, NodeFlowSlot::default());
        }
        self.slots[index] = match u16::try_from(flow.position()) {
            Ok(position) if position < NodeFlowSlot::OVERFLOW => {
                // The overflow holds exactly the nodes whose slot says so.
                if !self.overflow.is_empty() {
                    self.overflow.remove(&node);
                }
                NodeFlowSlot(position)
            }
            _ => {
                self.overflow.insert(node, flow);
                NodeFlowSlot(NodeFlowSlot::OVERFLOW)
            }
        };
    }

    pub fn remove(&mut self, node: &NodeId) -> Option<crate::flow::FlowId> {
        let index = self.slot(node)?;
        let slot = std::mem::take(self.slots.get_mut(index)?);
        slot.flow()
            .unwrap_or_else(|FlowInOverflow| self.overflow.remove(node))
    }

    pub fn contains_key(&self, node: &NodeId) -> bool {
        self.get(node).is_some()
    }

    /// The nodes with a flow node and their flows, in node order.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, crate::flow::FlowId)> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.0 != 0)
            .map(move |(index, _)| {
                let node = NodeId::new(self.base + index as u32);
                (node, self.get(&node).expect("a filled slot has a flow"))
            })
    }
}

/// Two maps are equal when they hold the same node → flow entries for the
/// same arena base; unused trailing slots do not count.
impl PartialEq for NodeFlowMap {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base && self.iter().eq(other.iter())
    }
}

impl<V: Copy> DenseNodeMap<V>
where
    NodeSlot<V>: StoreRecord,
{
    /// Make the directory addressable immediately. Until packing, its
    /// words are zero and a snapshot reads the source's own map.
    pub fn for_tree(arena: &NodeArena) -> Self {
        let base = arena.node_base();
        let len = arena.len() as u32;
        let words = if arena.is_published() {
            StoreVec::claim_complete_groups(base, len, SymbolWord::WIDTH)
        } else {
            StoreVec::new()
        };
        Self {
            base,
            slots: vec![NodeSlot::default(); len as usize],
            words,
        }
    }

    fn slot(&self, node: &NodeId) -> Option<usize> {
        node.index()
            .checked_sub(self.base)
            .map(|offset| offset as usize)
    }

    pub fn get(&self, node: &NodeId) -> Option<&V> {
        self.slots.get(self.slot(node)?)?.0.as_ref()
    }

    pub fn insert(&mut self, node: NodeId, value: V) -> Option<V> {
        let index = self
            .slot(&node)
            .expect("a bound node belongs to the bind's own arena");
        if index >= self.slots.len() {
            self.slots.resize(index + 1, NodeSlot::default());
        }
        self.slots[index].0.replace(value)
    }

    pub fn remove(&mut self, node: &NodeId) -> Option<V> {
        let index = self.slot(node)?;
        self.slots.get_mut(index)?.0.take()
    }

    pub fn contains_key(&self, node: &NodeId) -> bool {
        self.get(node).is_some()
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.slots.iter_mut().filter_map(|slot| slot.0.as_mut())
    }

    pub fn iter(&self) -> impl Iterator<Item = (NodeId, V)> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(move |(index, slot)| {
                slot.0
                    .map(|value| (NodeId::new(self.base + index as u32), value))
            })
    }
}

impl<V: Copy> std::ops::Index<&NodeId> for DenseNodeMap<V>
where
    NodeSlot<V>: StoreRecord,
{
    type Output = V;

    fn index(&self, node: &NodeId) -> &V {
        self.get(node).expect("node carries an entry")
    }
}

/// Two maps are equal when they hold the same node → value entries for the
/// same arena base; unused trailing slots do not count.
impl<V: Copy + PartialEq> PartialEq for DenseNodeMap<V>
where
    NodeSlot<V>: StoreRecord,
{
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base && self.iter().eq(other.iter())
    }
}

#[cfg(test)]
#[path = "../tests/unit/declare/tests.rs"]
mod tests;
