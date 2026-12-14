//! M5 6.1: control-flow narrowing — prelude + FlowType + the
//! getTypeAtFlowNode walk skeleton (m5-flow-steps.md stage 6.1).
//!
//! The bind-time graph exists since M2 stage 3.5 (binder flow.rs);
//! this module is the check-time half: `getFlowTypeOfReference`
//! resolves a reference's type by walking the graph backward from the
//! reference's flow node (checker-key-functions.md §4).
//!
//! tsc SHAPE FACT (70394-70501): `getTypeAtFlowNode` and the arm
//! workers are CLOSURES inside getFlowTypeOfReference — `flowDepth`,
//! the cache `key`, and the reference/declared/initial/flowContainer
//! bindings are per-query locals, NOT checker globals. The port models
//! the query locals as [`FlowQuery`] threaded through the walk;
//! `sharedFlowNodes`/`sharedFlowTypes` ARE checker globals trimmed via
//! `sharedFlowStart` (here: one Vec truncated on query exit, ALSO on
//! CheckAbort unwind — the unwind invariant).
//!
//! FlowIds are per-file (each file binds its own FlowArena); a walk
//! never leaves the reference's file — the Start outer-container
//! resume rule stays in-file by construction — so the query pins the
//! owning file index once.
//!
//! Stage state (M5 COMPLETE): every walk arm — assignment,
//! array-mutation (6.2), branch/loop JOINs with the loop-label
//! fixpoint (6.3), condition/switch with the full narrow.rs dispatch,
//! the call arm with effects signatures (6.4), and reachability
//! (6.6) — is LIVE, and both caller initialType ladders are flipped
//! (checkIdentifier + the access.rs assume-uninitialized arm).
//!
//! Flow queries now propagate dependency failures to the ordinary
//! outer containment boundary. Successful walks always return their
//! computed answer and participate in the same loop cache as tsc.

#[path = "flow_caches.rs"]
pub(crate) mod caches;

use tsc_binder::flow::{FlowArena, FlowData, FlowId, FlowNode};
use tsc_binder::{node_util, SymbolId};
use tsc_diagnostics::gen as diagnostics;
use tsc_syntax::{NodeData, NodeId, NodeLookup, Published, SyntaxKind};
use tsc_types::{
    CheckMode, EscapedName, FlowFlags, JsString, NodeCheckFlags, NodeFlags, SymbolFlags, TypeData,
    TypeFlags, TypeId,
};

use crate::flow_memo::{memo_shared_node, MemoKey, FLOW_DEPTH_LIMIT};
use crate::links::IdentifierRoot;
use crate::state::{CheckResult, CheckerState};

/// tsc FlowType = Type | IncompleteType (checker-key §4.1). The
/// `Incomplete` wrapper means "computed while a loop back-edge was
/// still being resolved — a lower bound, not final"; it is what makes
/// loop narrowing terminate correctly (consumed by the 6.3 fixpoint).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FlowType {
    Type(TypeId),
    // Produced by the 6.3 loop-label fixpoint (the in-progress
    // back-edge answer and the incomplete-first-antecedent result);
    // the Compound/array-mutation arms and the branch join re-wrap
    // their antecedents' completeness.
    Incomplete(TypeId),
}

impl FlowType {
    /// tsc-port: getTypeFromFlowType @6.0.3
    /// tsc-hash: b102170afea35b25b1b0f2ee9fa04a3359d2c31b606cd547af93348e44092dca
    /// tsc-span: _tsc.js:70067-70069
    pub(crate) fn get_type(self) -> TypeId {
        match self {
            FlowType::Type(ty) | FlowType::Incomplete(ty) => ty,
        }
    }

    /// tsc-port: isIncomplete @6.0.3
    /// tsc-hash: c858fa411b18f0051d3bf4547d2599fcec6882bc07fc14e3cd8f63c87577f3a5
    /// tsc-span: _tsc.js:70064-70066
    pub(crate) fn is_incomplete(self) -> bool {
        matches!(self, FlowType::Incomplete(_))
    }
}

/// The per-query locals of tsc getFlowTypeOfReference (70394): the
/// reference bindings plus `flowDepth` (reset per query — NOT checker
/// state), this query's window into the shared-flow cache, and the
/// loop-label cache `key`/`isKeySet` memo pair (70395/70413).
pub(crate) struct FlowQuery<'a> {
    pub(crate) reference: NodeId,
    pub(crate) declared_type: TypeId,
    pub(crate) initial_type: TypeId,
    pub(crate) flow_container: Option<NodeId>,
    /// Owning file of this flow graph (FlowIds are
    /// per-file; the walk never leaves it).
    file: usize,
    /// Validated together with `file` at query entry. Neither field changes:
    /// every antecedent and Start-container resume stays in this file, and
    /// recursive queries carry their own graph. FlowId bounds stay checked.
    arena: &'a FlowArena,
    pub(crate) flow_depth: u32,
    pub(crate) shared_flow_start: usize,
    /// Reference-specific reads taint frames younger than this walk.
    pub(crate) walk_floor: u32,
    pub(crate) impure_shared: u32,
    pub(crate) reduce_depth: u32,
    pub(crate) memo_key: Option<MemoKey>,
    pub(crate) memo_used: bool,
    pub(crate) memo_aborted: bool,
    pub(crate) memo_faithful: bool,
    /// tsc `key`/`isKeySet` (70395-70396): the lazily computed flow
    /// cache key — outer None = not computed yet (isKeySet false),
    /// Some(None) = computed, reference has no key.
    pub(crate) key: Option<Option<FlowCacheKey>>,
    /// tsc getSyntheticElementAccess (55897): a destructuring query's
    /// reference is the parse-node-factory access chain
    /// `base["p0"]["p1"]…` with the base access's flowNode. The arena
    /// is immutable to the checker, so the synthetic chain is DATA on
    /// the query — `reference` holds the real BASE node and this
    /// holds the accessed-name chain (outermost last, already
    /// escaped). Every reference-shaped probe of the walk consults it
    /// (matching, cache keys, the Start resume rule, the postlude
    /// probes); None = a plain node reference.
    pub(crate) synthetic_props: Option<Vec<EscapedName>>,
    /// tsc getFlowTypeInConstructor/InStaticBlocks (56195/56212): the
    /// factory reference is `this.<accessName>` — a chain whose ROOT
    /// is the factory `this`, not a real node. When set,
    /// `synthetic_props` holds the single accessed name, `reference`
    /// holds the enclosing CONTAINER (constructor/static block — a
    /// real node for file identity only), and the chain-grounding
    /// matchers test ThisKeyword kind like tsc's isMatchingReference
    /// this arm (69462-69463) instead of node matching.
    pub(crate) synthetic_this_root: bool,
    /// Existing record of a plain Identifier outside a `this` type query: its
    /// full record's location (it survives directory growth), or a read by
    /// its node for a record that holds only its symbol (such a record moves
    /// when another field is written); its symbol remains a live read.
    pub(crate) identifier_root: IdentifierRoot,
}

impl FlowQuery<'_> {
    /// Whether the query's reference is a plain Identifier with a resolved
    /// symbol that the identifier matcher reads (by location or by node).
    #[inline]
    pub(crate) fn has_identifier_root(&self) -> bool {
        self.identifier_root.is_some()
    }
}

// The source shape and record location use the ordinary query's padding.
#[cfg(all(
    target_pointer_width = "64",
    not(any(test, feature = "flow-memo-shadow"))
))]
const _: () = assert!(std::mem::size_of::<FlowQuery>() == 136);

impl<'a> FlowQuery<'a> {
    #[cfg(test)]
    pub(crate) fn for_memo_test(state: &mut CheckerState<'a>, reference: NodeId) -> Self {
        FlowQuery {
            reference,
            declared_type: state.tables.intrinsics.string,
            initial_type: state.tables.intrinsics.string,
            flow_container: None,
            file: state.binder.file_index_of_node(reference),
            arena: state
                .binder
                .flow_arena(state.binder.file_index_of_node(reference)),
            flow_depth: 0,
            shared_flow_start: state.shared_flow.len(),
            walk_floor: state.flow_memo.next_serial(),
            impure_shared: 0,
            reduce_depth: 0,
            memo_key: None,
            memo_used: false,
            memo_aborted: false,
            memo_faithful: false,
            key: None,
            synthetic_props: None,
            synthetic_this_root: false,
            identifier_root: IdentifierRoot::NONE,
        }
    }

    #[inline]
    pub(crate) fn file_index(&self) -> usize {
        self.file
    }

    #[inline]
    fn flow(&self, flow: FlowId) -> &'a FlowNode {
        self.arena.flow(flow)
    }

    #[inline]
    fn payload(&self, flow: FlowId) -> FlowData<'_> {
        self.arena.payload(flow)
    }
}

fn plain_flow_antecedent(flow: &FlowNode) -> FlowId {
    flow.antecedent().expect(
        "plain flow kinds (Assignment/Call/Condition/SwitchClause/ArrayMutation/ReduceLabel) \
         are constructed with exactly one antecedent",
    )
}

/// A per-query shared answer and the dependencies of its original walk.
#[derive(Clone, Copy)]
pub(crate) struct SharedFlow {
    pub(crate) flow: FlowId,
    pub(crate) flow_type: FlowType,
    pub(crate) transient: u32,
    pub(crate) reference: u32,
    pub(crate) height: u16,
    pub(crate) flags: u8,
}

/// The numeric portion before the first dot in a loop reference key.
/// Identifier and `this` use the same four field positions. The value
/// u32::MAX stands for the absent container (-1), outside every ID domain.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum FlowKeyPrefix {
    Fields([u32; 4]),
    Node(NodeId, TypeId),
}

/// Most roots fit inline. Accesses keep the exact dotted JavaScript string,
/// so a literal property containing a dot compares like the corresponding path.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) enum FlowCacheKey {
    Root(FlowKeyPrefix),
    Access(std::sync::Arc<(FlowKeyPrefix, JsString)>),
}

impl FlowCacheKey {
    fn this(container: Option<NodeId>, declared: TypeId, initial: TypeId) -> Self {
        Self::Root(FlowKeyPrefix::Fields([
            0,
            container.map_or(u32::MAX, NodeId::index),
            declared.index(),
            initial.index(),
        ]))
    }

    fn suffix_mut(&mut self) -> &mut JsString {
        if let Self::Root(prefix) = *self {
            *self = Self::Access(std::sync::Arc::new((prefix, JsString::new())));
        }
        let Self::Access(access) = self else {
            unreachable!()
        };
        &mut std::sync::Arc::make_mut(access).1
    }
}

/// One in-progress loop-label fixpoint frame: tsc's parallel
/// flowLoopNodes[i]/flowLoopKeys[i]/flowLoopTypes[i] entry at index
/// i < flowLoopCount (the Vec length here). Published before a
/// back-edge walk so a self-referencing inner query returns the
/// partial union tagged incomplete; popped when the walk returns.
pub(crate) struct FlowLoopEntry {
    pub(crate) file: usize,
    pub(crate) flow: FlowId,
    pub(crate) key: FlowCacheKey,
    pub(crate) types: Vec<TypeId>,
    pub(crate) serial: u32,
}

impl<'a> CheckerState<'a> {
    /// tsc-port: createFlowType @6.0.3
    /// tsc-hash: 6c62e978ce2e99049bfa9f92da21d61691a7fd53aea3085dd19d06425de9526b
    /// tsc-span: _tsc.js:70070-70072
    ///
    /// `never` is replaced by silentNeverType INSIDE incomplete
    /// wrappers — "back-edge unresolved" must stay distinguishable
    /// from a real never.
    pub(crate) fn create_flow_type(&self, ty: TypeId, incomplete: bool) -> FlowType {
        if incomplete {
            FlowType::Incomplete(if self.tables.flags_of(ty).intersects(TypeFlags::NEVER) {
                self.tables.intrinsics.silent_never
            } else {
                ty
            })
        } else {
            FlowType::Type(ty)
        }
    }

    // ---- flow-graph accessors (per-file arenas) ----

    /// tsc `reference.flowNode` (the canHaveFlowNode side table).
    /// tsrs-native: binder node_flow side-table read.
    pub(crate) fn flow_node_of(&self, node: NodeId) -> Option<FlowId> {
        tsc_binder::published_node_flow(node).unwrap_or_else(|_| self.overflow_flow_node_of(node))
    }

    /// The flow node of a node whose slot sends the read to its file's
    /// overflow (a file with 65,535 flow nodes or more).
    #[cold]
    #[inline(never)]
    fn overflow_flow_node_of(&self, node: NodeId) -> Option<FlowId> {
        let file = self.binder.try_file_index_of_node(node)?;
        self.binder.file(file).node_flow.get(&node)
    }

    /// tsrs-native: per-file FlowArena flags read.
    pub(crate) fn flow_flags_of(&self, file: usize, flow: FlowId) -> FlowFlags {
        self.binder.file(file).flow.flow(flow).flags
    }

    /// The single antecedent of a plain (non-label) flow node.
    /// tsrs-native: per-file FlowArena antecedent read; plain kinds
    /// store exactly one antecedent (binder flow.rs shape).
    pub(crate) fn flow_antecedent(&self, file: usize, flow: FlowId) -> FlowId {
        plain_flow_antecedent(self.binder.file(file).flow.flow(flow))
    }

    /// Read the active label list. Both ordinary and reduced lists belong to
    /// the immutable flow graph, so a recursive walk can keep the returned
    /// slice even while a nested reduction replaces the map entry.
    pub(crate) fn flow_label_antecedents(&self, file: usize, flow: FlowId) -> &'a [FlowId] {
        let arena = self.binder.flow_arena(file);
        self.flow_label_antecedents_from(file, arena, flow, arena.flow(flow))
    }

    #[inline]
    fn flow_label_antecedents_from<'graph>(
        &self,
        file: usize,
        arena: &'graph FlowArena,
        flow: FlowId,
        flow_node: &'graph FlowNode,
    ) -> &'graph [FlowId] {
        if self.reduce_label_overrides().is_empty() {
            return arena.antecedents_from(flow_node);
        }
        self.antecedents_under_reduction(file, arena, flow, flow_node)
    }

    #[inline(never)]
    fn antecedents_under_reduction<'graph>(
        &self,
        file: usize,
        arena: &'graph FlowArena,
        flow: FlowId,
        flow_node: &'graph FlowNode,
    ) -> &'graph [FlowId] {
        if let Some(&origin) = self.reduce_label_overrides().get(&(file, flow)) {
            let FlowData::ReduceLabel { antecedents, .. } = arena.payload(origin) else {
                unreachable!("an override names its originating ReduceLabel");
            };
            antecedents
        } else {
            arena.antecedents_from(flow_node)
        }
    }

    fn flow_payload_node(&self, file: usize, flow: FlowId) -> Option<NodeId> {
        self.binder.file(file).flow.flow(flow).payload_node()
    }

    // ---- the entry ----

    /// tsc-port: getFlowTypeOfReference @6.0.3
    /// tsc-hash: 2495e2c0431a9096a4037d567adf9bbe636410c94f947585e84906f969aae63e
    /// tsc-span: _tsc.js:70394-70412
    ///
    /// The prologue + postlude of the query (the closures port as the
    /// FlowQuery walk family below). The flowNode parameter defaults
    /// to the reference's own flow node; callers with an explicit one
    /// (getNarrowedTypeOfSymbol's `location.flowNode`) use
    /// `get_flow_type_of_reference_at`.
    pub(crate) fn get_flow_type_of_reference(
        &mut self,
        reference: NodeId,
        declared_type: TypeId,
        initial_type: TypeId,
        flow_container: Option<NodeId>,
    ) -> CheckResult<TypeId> {
        self.get_flow_type_of_reference_at(
            reference,
            declared_type,
            initial_type,
            flow_container,
            reference,
        )
    }

    /// tsc-port: getFlowTypeOfReference @6.0.3 (explicit flowNode form)
    /// tsc-hash: 2495e2c0431a9096a4037d567adf9bbe636410c94f947585e84906f969aae63e
    /// tsc-span: _tsc.js:70394-70412
    ///
    /// The walk follows the flow node of `flow_location`. A pseudo-reference
    /// of getNarrowedTypeOfSymbol (a binding pattern) can be narrowed at a
    /// use in another file, so the flow graph is the location's file.
    pub(crate) fn get_flow_type_of_reference_at(
        &mut self,
        reference: NodeId,
        declared_type: TypeId,
        initial_type: TypeId,
        flow_container: Option<NodeId>,
        flow_location: NodeId,
    ) -> CheckResult<TypeId> {
        let flow_node = self.flow_node_of(flow_location);
        let flow_file = self.binder.file_index_of_node(flow_location);
        self.get_flow_type_of_reference_full(
            reference,
            None,
            /*synthetic_this_root*/ false,
            declared_type,
            initial_type,
            flow_container,
            flow_node,
            flow_file,
        )
    }

    /// tsrs-native: getTypePredicateFromBody's condition query
    /// (checkIfExpressionRefinesParameter, 79060-79074) — tsc mints
    /// checker-side TrueCondition/FalseCondition flow nodes over the
    /// return expression and walks from them. The port's binder graph
    /// is immutable to the checker, so the synthetic head COMPOSES:
    /// antecedent-walk + one getTypeAtFlowCondition step inside ONE
    /// query (same shared-flow scoping and postlude choreography as
    /// get_flow_type_of_reference_full). `antecedent = None` is tsc's
    /// fresh Start head — the walk would answer initialType. The head
    /// is acyclic by construction, so no loop or incompleteness can
    /// originate from it (recorded deviation: composition instead of
    /// node minting — semantics identical, pinned).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn flow_type_through_synthetic_condition(
        &mut self,
        reference: NodeId,
        declared_type: TypeId,
        initial_type: TypeId,
        flow_container: Option<NodeId>,
        antecedent: Option<FlowId>,
        condition: NodeId,
        assume_true: bool,
    ) -> CheckResult<TypeId> {
        if self.flow_analysis_disabled {
            return Ok(self.tables.intrinsics.error);
        }
        self.flow_invocation_count += 1;
        let shared_checkpoint = self.shared_flow.begin_query();
        let shared_flow_start = self.shared_flow.len();
        let file = self.binder.file_index_of_node(reference);
        let mut query = FlowQuery {
            reference,
            declared_type,
            initial_type,
            flow_container,
            file,
            arena: self.binder.flow_arena(file),
            flow_depth: 0,
            shared_flow_start,
            walk_floor: self.flow_memo.next_serial(),
            impure_shared: 0,
            reduce_depth: 0,
            memo_key: None,
            memo_used: false,
            memo_aborted: false,
            memo_faithful: false,
            key: None,
            synthetic_props: None,
            synthetic_this_root: false,
            identifier_root: IdentifierRoot::NONE,
        };
        let frame_depth = self.flow_memo.frame_depth();
        let saved_height = self.flow_memo.save_height();
        let walk = self.synthetic_condition_walk(&mut query, antecedent, condition, assume_true);
        self.flow_memo.restore_height(saved_height);
        debug_assert_eq!(self.flow_memo.frame_depth(), frame_depth);
        debug_assert_eq!(query.reduce_depth, 0);
        self.shared_flow.restore(shared_checkpoint);
        walk.and_then(|flow_type| {
            self.flow_query_postlude(
                query.reference,
                query.synthetic_props.is_some(),
                query.declared_type,
                flow_type.get_type(),
            )
        })
    }

    /// The synthetic head's condition step — getTypeAtFlowCondition's
    /// body (70611-70627) over a walk that started at the antecedent
    /// instead of a minted condition node.
    fn synthetic_condition_walk(
        &mut self,
        query: &mut FlowQuery,
        antecedent: Option<FlowId>,
        condition: NodeId,
        assume_true: bool,
    ) -> CheckResult<FlowType> {
        let flow_type = match antecedent {
            Some(flow) => self.get_type_at_flow_node(query, flow)?,
            None => self.create_flow_type(query.initial_type, /*incomplete*/ false),
        };
        let ty = flow_type.get_type();
        if self.tables.flags_of(ty).intersects(TypeFlags::NEVER) {
            return Ok(flow_type);
        }
        let non_evolving_type = self.finalize_evolving_array_type(ty)?;
        let narrowed_type = self.narrow_type(query, non_evolving_type, condition, assume_true)?;
        if narrowed_type == non_evolving_type {
            return Ok(flow_type);
        }
        Ok(self.create_flow_type(narrowed_type, flow_type.is_incomplete()))
    }

    /// The full-parameter body behind the plain and synthetic
    /// (destructuring / this-property) entries; `synthetic_props`
    /// carries the getSyntheticElementAccess chain when the reference
    /// is not a real node, and `synthetic_this_root` marks the
    /// getFlowTypeInConstructor/InStaticBlocks factory-`this` root.
    /// tsrs-native: parameter split of the same tsc span (the extra
    /// arms are tsc's optional parameters plus the two synthetic
    /// encodings — a struct would just rename the call sites).
    #[allow(clippy::too_many_arguments)]
    fn get_flow_type_of_reference_full(
        &mut self,
        reference: NodeId,
        synthetic_props: Option<Vec<EscapedName>>,
        synthetic_this_root: bool,
        declared_type: TypeId,
        initial_type: TypeId,
        flow_container: Option<NodeId>,
        flow_node: Option<FlowId>,
        flow_file: usize,
    ) -> CheckResult<TypeId> {
        if self.flow_analysis_disabled {
            return Ok(self.tables.intrinsics.error);
        }
        let Some(flow_node) = flow_node else {
            return Ok(declared_type);
        };
        self.flow_invocation_count += 1;
        let arena = self.binder.flow_arena(flow_file);
        let first = arena.flow(flow_node);
        if first.flags.intersects(FlowFlags::START)
            && first
                .payload_node()
                .is_none_or(|node| Some(node) == flow_container)
        {
            // A fresh query at its own Start has no outer flow to resume
            // and no shared answer to consume. The single height-zero
            // step cannot publish a memo. Keep the walk/frame serials and
            // propagate its counter flags just as for an uncached walk.
            self.flow_memo.next_serial();
            let saved_height = self.flow_memo.save_height();
            let frame = self.flow_frame_begin();
            self.flow_frame_end(frame);
            self.flow_memo.restore_height(saved_height);
            return self.flow_query_postlude(
                reference,
                synthetic_props.is_some(),
                declared_type,
                initial_type,
            );
        }
        let shared_checkpoint = self.shared_flow.begin_query();
        let shared_flow_start = self.shared_flow.len();
        let mut query = FlowQuery {
            reference,
            declared_type,
            initial_type,
            flow_container,
            file: flow_file,
            arena,
            flow_depth: 0,
            shared_flow_start,
            walk_floor: self.flow_memo.next_serial(),
            impure_shared: 0,
            reduce_depth: 0,
            memo_key: None,
            memo_used: false,
            memo_aborted: false,
            memo_faithful: false,
            key: None,
            synthetic_props,
            synthetic_this_root,
            identifier_root: IdentifierRoot::NONE,
        };
        query.memo_key = self.flow_memo_key(&mut query);
        let frame_depth = self.flow_memo.frame_depth();
        let saved_height = self.flow_memo.save_height();
        let mut walk = self.get_type_at_flow_node(&mut query, flow_node);
        if query.memo_aborted {
            // A replacement can omit shared entries and make a later branch
            // deeper. Replay the whole walk faithfully before reporting TS2563.
            self.shared_flow.restart_query(shared_checkpoint);
            query.impure_shared = 0;
            query.memo_used = false;
            query.memo_aborted = false;
            query.memo_faithful = true;
            walk = self.get_type_at_flow_node(&mut query, flow_node);
        }
        self.flow_memo.restore_height(saved_height);
        debug_assert_eq!(self.flow_memo.frame_depth(), frame_depth);
        debug_assert_eq!(query.reduce_depth, 0);
        // sharedFlowCount = sharedFlowStart — restored BEFORE the `?`
        // so a CheckAbort unwind leaves no shared-cache residue (the
        // unwind invariant).
        self.shared_flow.restore(shared_checkpoint);
        walk.and_then(|flow_type| {
            self.flow_query_postlude(
                query.reference,
                query.synthetic_props.is_some(),
                query.declared_type,
                flow_type.get_type(),
            )
        })
    }

    /// The getFlowTypeOfReference tail (70407-70411): evolving-array
    /// finalization and the unreachable/NonNull declared-type reverts.
    /// tsrs-native: extracted tail of
    /// get_flow_type_of_reference_at (same tsc span).
    fn flow_query_postlude(
        &mut self,
        reference: NodeId,
        synthetic: bool,
        declared_type: TypeId,
        evolved_type: TypeId,
    ) -> CheckResult<TypeId> {
        // The getFlowTypeOfReference postlude (70408): an
        // evolving-array answer at an array-operation reference stays
        // autoArrayType; everything else finalizes.
        // Synthetic destructuring references (6.4b) skip both node
        // probes: tsc's factory node is never an array-operation
        // target (its parent is the destructuring element) and never
        // sits under a NonNullExpression.
        let result_type = if self
            .tables
            .object_flags_of(evolved_type)
            .intersects(tsc_types::ObjectFlags::EVOLVING_ARRAY)
            && !synthetic
            && self.is_evolving_array_operation_target(reference, /*check_properties*/ true)?
        {
            self.auto_array_type()?
        } else {
            self.finalize_evolving_array_type(evolved_type)?
        };
        if result_type == self.tables.intrinsics.unreachable_never {
            return Ok(declared_type);
        }
        if !synthetic
            && self
                .parent_of(reference)
                .is_some_and(|parent| self.kind_of(parent) == SyntaxKind::NonNullExpression)
            && !self
                .tables
                .flags_of(result_type)
                .intersects(TypeFlags::NEVER)
        {
            // 70409: an all-nullable answer under a NonNullExpression
            // parent reverts to the declared type (live from 6.2 on —
            // the flipped initialType ladder sends real undefined
            // through straight-line queries).
            let filtered =
                self.get_type_with_facts(result_type, tsc_types::TypeFacts::NE_UNDEFINED_OR_NULL)?;
            if self.tables.flags_of(filtered).intersects(TypeFlags::NEVER) {
                return Ok(declared_type);
            }
        }
        Ok(result_type)
    }

    /// tsc-port: reportFlowControlError @6.0.3
    /// tsc-hash: 7ecd1be42943a912b0e6d7785dfa14424372e9f7196c7454a89370e2b33e9181
    /// tsc-span: _tsc.js:70234-70239
    fn report_flow_control_error(&mut self, node: NodeId) {
        let block = self.find_ancestor(Some(node), |state, n| {
            let kind = state.kind_of(n);
            let is_function_or_module_block = kind == SyntaxKind::SourceFile
                || kind == SyntaxKind::ModuleBlock
                || (kind == SyntaxKind::Block
                    && state.parent_of(n).is_some_and(|parent| {
                        node_util::is_function_like_kind(state.kind_of(parent))
                    }));
            if is_function_or_module_block {
                crate::expr::Ancestor::Yes
            } else {
                crate::expr::Ancestor::No
            }
        });
        let Some(block) = block else {
            // Every node sits under a SourceFile ancestor (a
            // SourceFile always satisfies the predicate); defensive
            // node-span fallback.
            self.error_at(
                Some(node),
                &diagnostics::The_containing_function_or_module_body_is_too_large_for_control_flow_analysis,
                &[],
            );
            return;
        };
        let source = self.binder.source_of_node(block);
        let statements_pos = match &self.data_of(block) {
            NodeData::SourceFile(data) => data.statements,
            NodeData::ModuleBlock(data) => data.statements,
            NodeData::Block(data) => data.statements,
            _ => unreachable!("isFunctionOrModuleBlock ancestors carry statements"),
        }
        .map(|statements| self.binder.node_array(statements).pos as usize)
        .unwrap_or_else(|| self.pos_of(block) as usize);
        // createFileDiagnostic over the token span at statements.pos
        // (byte offsets → UTF-16, the diagnostic surface's unit).
        let (start, end) = node_util::get_span_of_token_at_position(source, statements_pos);
        let to_utf16 = |byte: usize| -> u32 {
            source
                .positions()
                .byte_to_utf16((byte) as u32)
                .unwrap_or(byte as u32)
        };
        let start_utf16 = to_utf16(start);
        let length_utf16 = to_utf16(end).saturating_sub(start_utf16);
        let diagnostic = tsc_diagnostics::Diagnostic::new_js(
            Some(source.file_name.clone()),
            Some(start_utf16),
            Some(length_utf16),
            tsc_diagnostics::MessageChain::new(
                &diagnostics::The_containing_function_or_module_body_is_too_large_for_control_flow_analysis,
                &[],
            ),
        );
        self.diagnostics.push(diagnostic);
    }

    // ---- the backward walk ----

    /// tsc-port: getTypeAtFlowNode @6.0.3
    /// tsc-hash: d6f922eff975f535bf1d4f9a1e1957a468d81e8f1e670732ea98edb3ce4258fa
    /// tsc-span: _tsc.js:70420-70494
    ///
    /// The backward loop: flags dispatch, antecedent-walk-on-None for
    /// Assignment/Call/ArrayMutation, the per-query shared-node cache,
    /// the ReduceLabel antecedent swap (ported now — self-contained),
    /// the Start outer-container resume rule, and the depth-2000
    /// disable.
    pub(crate) fn get_type_at_flow_node(
        &mut self,
        query: &mut FlowQuery,
        flow: FlowId,
    ) -> CheckResult<FlowType> {
        if query.memo_aborted {
            return Ok(FlowType::Type(self.tables.intrinsics.error));
        }
        let entry_flow = flow;
        let mut flow = flow;
        if query.flow_depth == FLOW_DEPTH_LIMIT {
            if query.memo_used {
                query.memo_aborted = true;
                return Ok(FlowType::Type(self.tables.intrinsics.error));
            }
            let depth = query.flow_depth;
            self.trace_instant("getTypeAtFlowNode_DepthLimit", || {
                tsc_types::tracing::Args::new().with("depth", depth)
            });
            self.flow_memo.taint(0);
            self.flow_analysis_disabled = true;
            self.report_flow_control_error(query.reference);
            return Ok(FlowType::Type(self.tables.intrinsics.error));
        }
        let frame = self.flow_frame_begin();
        let mut memo = self.flow_frame_memo(query);
        query.flow_depth += 1;
        let mut shared: Option<FlowId> = None;
        let mut shared_height = None;
        let mut steps = 0;
        let flow_arena = query.arena;
        let flow_nodes = flow_arena.nodes();
        let walk = (|| loop {
            steps += 1;
            let flow_node = &flow_nodes[flow.index() as usize];
            let flags = flow_node.flags;
            if flags.intersects(FlowFlags::SHARED) {
                // The shared-flow cache is scoped to THIS
                // getFlowTypeOfReference invocation (sharedFlowStart..).
                if let Some(&cached) = self
                    .shared_flow
                    .find_in_query(query.shared_flow_start, flow)
                {
                    self.flow_memo_consume(cached.transient, cached.reference);
                    self.flow_memo.add_flags(cached.flags);
                    shared_height = Some(cached.height);
                    shared = None;
                    return Ok(cached.flow_type);
                }
                shared = Some(flow);
            }
            if let Some(memo) = memo.as_mut() {
                // A frame cannot use the memo under a reduce-label override.
                // The recorded length suffices for the probe. Read the actual
                // list only when we reach a label in the walk below.
                debug_assert!(self.reduce_label_overrides().is_empty());
                let ends_iteration = flags.intersects(
                    FlowFlags::TRUE_CONDITION
                        | FlowFlags::FALSE_CONDITION
                        | FlowFlags::SWITCH_CLAUSE,
                ) | flow_arena.has_multiple_antecedents(flow_node);
                if let Some((ty, ends_iteration)) = self.flow_memo_at_node(
                    query,
                    memo,
                    entry_flow,
                    flow,
                    ends_iteration,
                    shared,
                    #[cfg(feature = "flow-memo-shadow")]
                    &frame,
                ) {
                    query.memo_used = true;
                    // Go records the last shared node of the entire
                    // iteration, which a checkpoint hit cannot know.
                    shared = memo_shared_node(ends_iteration, shared);
                    return Ok(ty);
                }
            }
            let ty: FlowType;
            if flags.intersects(FlowFlags::ASSIGNMENT) {
                match self.get_type_at_flow_assignment(query, flow, flow_node)? {
                    Some(t) => ty = t,
                    None => {
                        flow = plain_flow_antecedent(flow_node);
                        continue;
                    }
                }
            } else if flags.intersects(FlowFlags::CALL) {
                match self.get_type_at_flow_call(query, flow_node)? {
                    Some(t) => ty = t,
                    None => {
                        flow = plain_flow_antecedent(flow_node);
                        continue;
                    }
                }
            } else if flags.intersects(FlowFlags::TRUE_CONDITION | FlowFlags::FALSE_CONDITION) {
                ty = self.get_type_at_flow_condition(query, flow_node)?;
            } else if flags.intersects(FlowFlags::SWITCH_CLAUSE) {
                ty = self.get_type_at_switch_clause(query, flow_node)?;
            } else if flags.intersects(FlowFlags::BRANCH_LABEL | FlowFlags::LOOP_LABEL) {
                let antecedents =
                    self.flow_label_antecedents_from(query.file, flow_arena, flow, flow_node);
                if antecedents.len() == 1 {
                    flow = antecedents[0];
                    continue;
                }
                let join = if flags.intersects(FlowFlags::BRANCH_LABEL) {
                    self.get_type_at_flow_branch_label(query, antecedents)
                } else {
                    self.get_type_at_flow_loop_label(query, flow, antecedents)
                };
                // Dependency failures are not flow answers. Every
                // production Err propagates to the outer containment
                // boundary after the join workers restore their
                // loop/reduce-label state.
                ty = join?;
            } else if flags.intersects(FlowFlags::ARRAY_MUTATION) {
                match self.get_type_at_flow_array_mutation(query, flow_node)? {
                    Some(t) => ty = t,
                    None => {
                        flow = plain_flow_antecedent(flow_node);
                        continue;
                    }
                }
            } else if flags.intersects(FlowFlags::REDUCE_LABEL) {
                // try/finally: walk the antecedent with the target
                // label's antecedents temporarily swapped (tsc mutates
                // target.antecedent in place; the override map is the
                // immutable-arena equivalent, restored ALSO on unwind).
                let FlowData::ReduceLabel { target, .. } = query.arena.payload_from(flow_node)
                else {
                    unreachable!("REDUCE_LABEL flag implies ReduceLabel payload");
                };
                let antecedent = plain_flow_antecedent(flow_node);
                let saved = self.replace_reduce_label((query.file, target), Some(flow));
                self.flow_memo.taint(0);
                query.reduce_depth += 1;
                let result = self.get_type_at_flow_node(query, antecedent);
                query.reduce_depth -= 1;
                self.replace_reduce_label((query.file, target), saved);
                ty = result?;
            } else if flags.intersects(FlowFlags::START) {
                // Start outer-resume: a bare non-this reference
                // declared outside the current flow container resumes
                // in the OUTER container's flow (funcexpr/arrow
                // capture); accesses and non-arrow `this` do not.
                if let Some(container) = flow_node.payload_node() {
                    // A synthetic destructuring reference (6.4b) IS an
                    // element access — accesses never resume outward.
                    let reference_kind = if query.synthetic_props.is_some() {
                        SyntaxKind::ElementAccessExpression
                    } else {
                        self.kind_of(query.reference)
                    };
                    if Some(container) != query.flow_container
                        && reference_kind != SyntaxKind::PropertyAccessExpression
                        && reference_kind != SyntaxKind::ElementAccessExpression
                        && !(reference_kind == SyntaxKind::ThisKeyword
                            && self.kind_of(container) != SyntaxKind::ArrowFunction)
                    {
                        // Start payloads are only recorded for
                        // fnexpr/arrow/object-literal-method containers
                        // (binder bind_container), whose bind_worker ran
                        // under the enclosing container's live flow and
                        // recorded node_flow; current_flow is never
                        // reset to None during subtree binding (no such
                        // assignment exists in the binder), so the
                        // container's flow node is always present.
                        flow = self
                            .flow_node_of(container)
                            .expect("Start containers record their own flowNode at bind time");
                        continue;
                    }
                }
                ty = FlowType::Type(query.initial_type);
            } else {
                // Unreachable terminus.
                ty = FlowType::Type(self.convert_auto_to_any(query.declared_type)?);
            }
            return Ok(ty);
        })();
        query.flow_depth -= 1;
        let (taint, height) = match shared_height {
            Some(height) => (self.flow_frame_end_with(frame, height), height),
            None => self.flow_frame_end(frame),
        };
        if let Some(memo) = memo {
            self.flow_memo_finish(
                query,
                memo,
                entry_flow,
                flow,
                &walk,
                taint,
                height,
                steps,
                shared,
                shared_height.is_some(),
            );
        }
        if let (Ok(ty), Some(shared_node)) = (&walk, shared.filter(|_| !query.memo_aborted)) {
            self.record_shared_flow(
                query,
                SharedFlow {
                    flow: shared_node,
                    flow_type: *ty,
                    transient: taint.transient,
                    reference: taint.reference,
                    height,
                    flags: taint.flags,
                },
            );
        }
        walk
    }

    // ---- the arms (assignment + array mutation live since 6.2,
    // branch/loop joins since 6.3, conditions/switch clauses/calls
    // since 6.4 via the narrow.rs dispatch + effects signatures) ----

    /// tsc-port: getTypeAtFlowAssignment @6.0.3
    /// tsc-hash: 06ef726ffa7b23b361ca0631413c45e9173551c164933920099df3bdafff5277
    /// tsc-span: _tsc.js:70502-70541
    ///
    /// The TS-band collapse of the containsMatchingReference
    /// expando-hoist test (70530-70535): getDeclaredExpandoInitializer
    /// reduces to the declaration's own initializer, and the only
    /// getExpandoInitializer returns surviving the caller's kind check
    /// are a DIRECT FunctionExpression/ArrowFunction initializer (the
    /// call/class/object-literal returns fail it).
    fn get_type_at_flow_assignment(
        &mut self,
        query: &mut FlowQuery,
        flow: FlowId,
        flow_node: &FlowNode,
    ) -> CheckResult<Option<FlowType>> {
        let node = flow_node
            .payload_node()
            .expect("ASSIGNMENT flow nodes carry a node payload (binder flow.rs)");
        // The binder has identified initialized declarations where a mismatch
        // cannot narrow the expression on the right of a for-in loop. The
        // binder symbol is fixed after publication. Export and merge
        // decisions still belong to this checker at this point in the walk.
        let declaration = flow_node.is_declaration_assignment();
        let plain = declaration && query.has_identifier_root() && query.synthetic_props.is_none();
        let matched = if plain {
            self.identifier_matches_declaration(
                query.reference,
                node,
                Some(query.identifier_root),
                flow_node.declaration_symbol(),
            )?
        } else {
            self.is_matching_query_reference(query, node)?
        };
        if matched {
            return self
                .matched_flow_assignment(query, flow, flow_node, node)
                .map(Some);
        }
        if plain {
            // Identifiers have no access prefix to match. The declaration
            // tag already rules out the for-in initializer below.
            return Ok(None);
        }
        if self.contains_matching_query_reference(query, node)? {
            if !self.is_reachable_flow_node(query.file, flow)? {
                return Ok(Some(FlowType::Type(
                    self.tables.intrinsics.unreachable_never,
                )));
            }
            if self.kind_of(node) == SyntaxKind::VariableDeclaration && self.is_var_const_like(node)
            {
                let initializer = match self.data_of(node) {
                    NodeData::VariableDeclaration(data) => data.initializer,
                    _ => None,
                };
                if initializer.is_some_and(|init| {
                    matches!(
                        self.kind_of(init),
                        SyntaxKind::FunctionExpression | SyntaxKind::ArrowFunction
                    )
                }) {
                    let antecedent = plain_flow_antecedent(flow_node);
                    return Ok(Some(self.get_type_at_flow_node(query, antecedent)?));
                }
            }
            return Ok(Some(FlowType::Type(query.declared_type)));
        }
        if !declaration && self.kind_of(node) == SyntaxKind::VariableDeclaration {
            let grand = self
                .parent_of(node)
                .and_then(|parent| self.parent_of(parent));
            if let Some(grand) = grand {
                if self.kind_of(grand) == SyntaxKind::ForInStatement {
                    let expression = match self.data_of(grand) {
                        NodeData::ForInStatement(data) => data.expression,
                        _ => None,
                    };
                    if let Some(expression) = expression {
                        if self.is_matching_query_reference(query, expression)?
                            || self.optional_chain_contains_query_reference(expression, query)?
                        {
                            let antecedent = plain_flow_antecedent(flow_node);
                            let walked = self.get_type_at_flow_node(query, antecedent)?;
                            if query.memo_aborted {
                                return Ok(Some(walked));
                            }
                            let finalized = self.finalize_evolving_array_type(walked.get_type())?;
                            return Ok(Some(FlowType::Type(
                                self.get_non_nullable_type_if_needed(finalized)?,
                            )));
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    // A successful match can recurse, resolve the assignment's type and
    // invoke the relation checker. Keep that work out of the frame used
    // to pass over unrelated assignments.
    #[inline(never)]
    fn matched_flow_assignment(
        &mut self,
        query: &mut FlowQuery,
        flow: FlowId,
        flow_node: &FlowNode,
        node: NodeId,
    ) -> CheckResult<FlowType> {
        if !self.is_reachable_flow_node(query.file, flow)? {
            return Ok(FlowType::Type(self.tables.intrinsics.unreachable_never));
        }
        if self.get_assignment_target_kind(node) == crate::expr::AssignmentKind::Compound {
            let antecedent = plain_flow_antecedent(flow_node);
            let flow_type = self.get_type_at_flow_node(query, antecedent)?;
            if query.memo_aborted {
                return Ok(flow_type);
            }
            let base = self.get_base_type_of_literal_type(flow_type.get_type())?;
            return Ok(self.create_flow_type(base, flow_type.is_incomplete()));
        }
        if query.declared_type == self.tables.intrinsics.auto
            || self.is_auto_array_type(query.declared_type)
        {
            if self.is_empty_array_assignment(node) {
                let never = self.tables.intrinsics.never;
                return Ok(FlowType::Type(self.get_evolving_array_type(never)));
            }
            let initial_or_assigned = self.get_initial_or_assigned_type(query, node)?;
            let assigned_type = self.get_widened_literal_type(initial_or_assigned)?;
            let assignable = self.is_type_assignable_to(assigned_type, query.declared_type)?;
            return Ok(FlowType::Type(if assignable {
                assigned_type
            } else {
                self.any_array_type()?
            }));
        }
        let t = if self.is_in_compound_like_assignment(node) {
            self.get_base_type_of_literal_type(query.declared_type)?
        } else {
            query.declared_type
        };
        if self.tables.flags_of(t).intersects(TypeFlags::UNION) {
            let assigned = self.get_initial_or_assigned_type(query, node)?;
            return Ok(FlowType::Type(
                self.get_assignment_reduced_type(t, assigned)?,
            ));
        }
        Ok(FlowType::Type(t))
    }

    /// tsc-port: getTypeAtFlowCall @6.0.3
    /// tsc-hash: f240349f4e790dee94cb460c193cd1465c8cbe3d311eaec928c71be72425d7be
    /// tsc-span: _tsc.js:70566-70587
    ///
    /// LIVE since 6.4f: an asserts-predicate signature narrows the
    /// continuation (typed asserts through narrowTypeByTypePredicate,
    /// bare `asserts x` through narrowTypeByAssertion over the
    /// argument), a never-returning signature terminates it as
    /// unreachable, and everything else walks the antecedent (None).
    fn get_type_at_flow_call(
        &mut self,
        query: &mut FlowQuery,
        flow_node: &FlowNode,
    ) -> CheckResult<Option<FlowType>> {
        let node = flow_node
            .payload_node()
            .expect("CALL flow nodes carry a node payload (binder flow.rs)");
        let Some(signature) = self.get_effects_signature(node)? else {
            return Ok(None);
        };
        let predicate = self.get_type_predicate_of_signature(signature)?;
        if let Some(predicate) = predicate {
            if matches!(
                predicate.kind,
                crate::narrow::TypePredicateKind::AssertsThis
                    | crate::narrow::TypePredicateKind::AssertsIdentifier
            ) {
                let antecedent = plain_flow_antecedent(flow_node);
                let flow_type = self.get_type_at_flow_node(query, antecedent)?;
                if query.memo_aborted {
                    return Ok(Some(flow_type));
                }
                let ty = self.finalize_evolving_array_type(flow_type.get_type())?;
                let narrowed_type = if predicate.ty.is_some() {
                    self.narrow_type_by_type_predicate(query, ty, &predicate, node, true)?
                } else if predicate.kind == crate::narrow::TypePredicateKind::AssertsIdentifier
                    && predicate.parameter_index >= 0
                {
                    let arguments = match self.data_of(node) {
                        NodeData::CallExpression(data) => data.arguments,
                        _ => None,
                    };
                    let arguments = self.nodes_of(arguments);
                    match usize::try_from(predicate.parameter_index)
                        .ok()
                        .and_then(|index| arguments.get(index).copied())
                    {
                        Some(argument) => self.narrow_type_by_assertion(query, ty, argument)?,
                        None => ty,
                    }
                } else {
                    ty
                };
                return Ok(Some(if narrowed_type == ty {
                    flow_type
                } else {
                    self.create_flow_type(narrowed_type, flow_type.is_incomplete())
                }));
            }
        }
        let return_type = self.get_return_type_of_signature(signature)?;
        if self
            .tables
            .flags_of(return_type)
            .intersects(TypeFlags::NEVER)
        {
            return Ok(Some(FlowType::Type(
                self.tables.intrinsics.unreachable_never,
            )));
        }
        Ok(None)
    }

    /// tsc-port: getTypeAtFlowCondition @6.0.3
    /// tsc-hash: 328e509f8b61bcb0e868b8f29358dad7ce31deb3a0166d8f907204841274c2d7
    /// tsc-span: _tsc.js:70614-70627
    ///
    /// A never antecedent short-circuits (dead edge), an identity
    /// narrowing returns the antecedent's FlowType unchanged
    /// (preserving Incomplete-ness), and a real narrowing re-wraps
    /// with the antecedent's completeness.
    fn get_type_at_flow_condition(
        &mut self,
        query: &mut FlowQuery,
        flow_node: &FlowNode,
    ) -> CheckResult<FlowType> {
        let antecedent = plain_flow_antecedent(flow_node);
        let flow_type = self.get_type_at_flow_node(query, antecedent)?;
        if query.memo_aborted {
            return Ok(flow_type);
        }
        let ty = flow_type.get_type();
        if self.tables.flags_of(ty).intersects(TypeFlags::NEVER) {
            return Ok(flow_type);
        }
        let assume_true = flow_node.flags.intersects(FlowFlags::TRUE_CONDITION);
        let non_evolving_type = self.finalize_evolving_array_type(ty)?;
        let node = flow_node
            .payload_node()
            .expect("Condition flows carry their expression payload (binder createFlowCondition)");
        let narrowed_type = self.narrow_type(query, non_evolving_type, node, assume_true)?;
        if narrowed_type == non_evolving_type {
            return Ok(flow_type);
        }
        Ok(self.create_flow_type(narrowed_type, flow_type.is_incomplete()))
    }

    /// tsc-port: getTypeAtSwitchClause @6.0.3
    /// tsc-hash: 564b6446e18668e072b934f29840f999d6fad7f2513be66bb5147bc7c158c26f
    /// tsc-span: _tsc.js:70628-70652
    ///
    /// LIVE since 6.4e: a matching discriminant narrows by the clause
    /// range, a matching typeof operand by the witnesses, a `switch
    /// (true)` by the clause conditions; otherwise the strict
    /// optional-chain containment strips and the discriminant-
    /// property path apply. Completeness re-wraps the antecedent's.
    fn get_type_at_switch_clause(
        &mut self,
        query: &mut FlowQuery,
        flow_node: &FlowNode,
    ) -> CheckResult<FlowType> {
        let FlowData::SwitchClause {
            switch_statement,
            clause_start,
            clause_end,
        } = query.arena.payload_from(flow_node)
        else {
            unreachable!("SWITCH_CLAUSE flag implies SwitchClause payload");
        };
        let (clause_start, clause_end) = (clause_start as usize, clause_end as usize);
        let switch_expression = match self.data_of(switch_statement) {
            NodeData::SwitchStatement(data) => data.expression,
            _ => None,
        };
        let antecedent = plain_flow_antecedent(flow_node);
        let flow_type = self.get_type_at_flow_node(query, antecedent)?;
        if query.memo_aborted {
            return Ok(flow_type);
        }
        let mut ty = flow_type.get_type();
        let Some(switch_expression) = switch_expression else {
            // The parser normally supplies a missing expression node.
            // A synthetic absent slot contributes no narrowing.
            return Ok(self.create_flow_type(ty, flow_type.is_incomplete()));
        };
        let expr = self.skip_parentheses(switch_expression);
        if self.is_matching_query_reference(query, expr)? {
            ty = self.narrow_type_by_switch_on_discriminant(
                ty,
                switch_statement,
                clause_start,
                clause_end,
            )?;
        } else if self.kind_of(expr) == SyntaxKind::TypeOfExpression
            && match self.data_of(expr) {
                NodeData::TypeOfExpression(data) => match data.expression {
                    Some(operand) => self.is_matching_query_reference(query, operand)?,
                    None => false,
                },
                _ => false,
            }
        {
            ty = self.narrow_type_by_switch_on_type_of(
                ty,
                switch_statement,
                clause_start,
                clause_end,
            )?;
        } else if self.kind_of(expr) == SyntaxKind::TrueKeyword {
            ty = self.narrow_type_by_switch_on_true(
                query,
                ty,
                switch_statement,
                clause_start,
                clause_end,
            )?;
        } else {
            if self
                .options
                .strict_option_value(self.options.strict_null_checks)
            {
                if self.optional_chain_contains_query_reference(expr, query)? {
                    ty = self.narrow_type_by_switch_optional_chain_containment(
                        ty,
                        switch_statement,
                        clause_start,
                        clause_end,
                        |state, t| {
                            !state.tables.flags_of(t).intersects(TypeFlags::from_bits(
                                TypeFlags::UNDEFINED.bits() | TypeFlags::NEVER.bits(),
                            ))
                        },
                    )?;
                } else if self.kind_of(expr) == SyntaxKind::TypeOfExpression {
                    let operand = match self.data_of(expr) {
                        NodeData::TypeOfExpression(data) => data.expression,
                        _ => None,
                    };
                    if let Some(operand) = operand {
                        if self.optional_chain_contains_query_reference(operand, query)? {
                            ty = self.narrow_type_by_switch_optional_chain_containment(
                                ty,
                                switch_statement,
                                clause_start,
                                clause_end,
                                |state, t| {
                                    let flags = state.tables.flags_of(t);
                                    if flags.intersects(TypeFlags::NEVER) {
                                        return false;
                                    }
                                    let is_undefined_literal = flags
                                        .intersects(TypeFlags::STRING_LITERAL)
                                        && matches!(
                                            state.tables.literal_data_of(t),
                                            Some(tsc_types::LiteralData::String(value)) if state.tables.literal_text(value) == "undefined"
                                        );
                                    !is_undefined_literal
                                },
                            )?;
                        }
                    }
                }
            }
            if let Some(access) = self.get_discriminant_property_access(query, expr, ty)? {
                ty = self.narrow_type_by_switch_on_discriminant_property(
                    ty,
                    access,
                    switch_statement,
                    clause_start,
                    clause_end,
                )?;
            }
        }
        Ok(self.create_flow_type(ty, flow_type.is_incomplete()))
    }

    /// An antecedent that is an EMPTY switch clause (clauseStart ==
    /// clauseEnd — the binder's artificial no-clause-matched edge) is
    /// deferred as the branch label's bypassFlow.
    /// tsrs-native: the inline antecedent test of
    /// getTypeAtFlowBranchLabel (70659).
    fn is_empty_switch_clause_flow(&self, query: &FlowQuery, flow: FlowId) -> bool {
        query.flow(flow).flags.intersects(FlowFlags::SWITCH_CLAUSE)
            && matches!(
                query.payload(flow),
                FlowData::SwitchClause {
                    clause_start,
                    clause_end,
                    ..
                } if clause_start == clause_end
            )
    }

    /// The branch-label bypass consult — REAL since 6.4e (the
    /// conservative-false stub became observable the moment the
    /// switch-clause arm went live; narrow.rs carries the pulled-
    /// forward isExhaustiveSwitchStatement/compute pair, and its
    /// remaining consumers — unreachable code, implicit returns —
    /// stay 6.6).
    /// tsrs-native: Option shim over the narrow.rs port.
    fn is_exhaustive_switch_statement(
        &mut self,
        switch_statement: Option<NodeId>,
    ) -> CheckResult<bool> {
        match switch_statement {
            Some(switch_statement) => self.is_exhaustive_switch_statement_real(switch_statement),
            None => Ok(false),
        }
    }

    /// tsc-port: getTypeAtFlowBranchLabel @6.0.3
    /// tsc-hash: 42a133e73000df9b5c537b6d2ea51a69a62e9fc2599264e382f1130505a81263
    /// tsc-span: _tsc.js:70653-70693
    ///
    /// The JOIN: union of the antecedent walks, with the
    /// empty-switch-clause bypass (deferred to after the loop, skipped
    /// when never/duplicate/exhaustive) and the declared-type
    /// short-circuit (an antecedent equal to an unnarrowed declared
    /// type makes the whole join that type).
    fn get_type_at_flow_branch_label(
        &mut self,
        query: &mut FlowQuery,
        antecedents: &[FlowId],
    ) -> CheckResult<FlowType> {
        let mut antecedent_types: Vec<TypeId> = Vec::new();
        let mut subtype_reduction = false;
        let mut seen_incomplete = false;
        let mut bypass_flow: Option<FlowId> = None;
        for &antecedent in antecedents {
            if bypass_flow.is_none() && self.is_empty_switch_clause_flow(query, antecedent) {
                bypass_flow = Some(antecedent);
                continue;
            }
            let flow_type = self.get_type_at_flow_node(query, antecedent)?;
            if query.memo_aborted {
                return Ok(flow_type);
            }
            let ty = flow_type.get_type();
            if ty == query.declared_type && query.declared_type == query.initial_type {
                return Ok(FlowType::Type(ty));
            }
            if !antecedent_types.contains(&ty) {
                antecedent_types.push(ty);
            }
            if !self.is_type_subset_of(ty, query.initial_type)? {
                subtype_reduction = true;
            }
            if flow_type.is_incomplete() {
                seen_incomplete = true;
            }
        }
        if let Some(bypass) = bypass_flow {
            // The default/no-match path of a non-exhaustive switch
            // rejoins here.
            let flow_type = self.get_type_at_flow_node(query, bypass)?;
            if query.memo_aborted {
                return Ok(flow_type);
            }
            let ty = flow_type.get_type();
            let switch_statement = match query.payload(bypass) {
                FlowData::SwitchClause {
                    switch_statement, ..
                } => Some(switch_statement),
                _ => None,
            };
            if !self.tables.flags_of(ty).intersects(TypeFlags::NEVER)
                && !antecedent_types.contains(&ty)
                && !self.is_exhaustive_switch_statement(switch_statement)?
            {
                if ty == query.declared_type && query.declared_type == query.initial_type {
                    return Ok(FlowType::Type(ty));
                }
                antecedent_types.push(ty);
                if !self.is_type_subset_of(ty, query.initial_type)? {
                    subtype_reduction = true;
                }
                if flow_type.is_incomplete() {
                    seen_incomplete = true;
                }
            }
        }
        let union = self.get_union_or_evolving_array_type(
            query,
            &antecedent_types,
            if subtype_reduction {
                tsc_types::UnionReduction::Subtype
            } else {
                tsc_types::UnionReduction::Literal
            },
        )?;
        Ok(self.create_flow_type(union, seen_incomplete))
    }

    /// tsc-port: getTypeAtFlowLoopLabel @6.0.3
    /// tsc-hash: e2be2f0eb5db01a25e38653a320096d0e34cef40629baedbbc0c1c53445bc027
    /// tsc-span: _tsc.js:70694-70755
    ///
    /// THE fixpoint (checker-key §4.4). The first antecedent (loop
    /// entry) resolves normally; back-edge antecedents resolve with
    /// the current partial union published on the flow-loop stack, so
    /// a self-reference returns the accumulated-so-far union tagged
    /// INCOMPLETE. Terminates because each pass only adds members.
    /// Its two non-negotiables:
    /// - the flowTypeCache swap during back-edge resolution (partial
    ///   results must not enter getTypeOfExpression's cache);
    /// - never caching while the first antecedent is incomplete.
    ///
    fn get_type_at_flow_loop_label(
        &mut self,
        query: &mut FlowQuery,
        flow: FlowId,
        antecedents: &[FlowId],
    ) -> CheckResult<FlowType> {
        // getFlowNodeId(flow) → flowLoopCaches[id]: FlowIds are
        // per-file, so (file, FlowId) is the cache identity.
        let Some(key) = self.get_or_set_cache_key(query)? else {
            return Ok(FlowType::Type(query.declared_type));
        };
        if let Some(cache) = self.flow_loop_caches.get(&(query.file, flow)) {
            if let Some(&cached) = cache.get(&key) {
                return Ok(FlowType::Type(cached));
            }
        }
        // An in-progress back-edge resolution of this same label+key:
        // answer the partial union as INCOMPLETE.
        for index in self.flow_loop_start as usize..self.flow_loop_stack.len() {
            let entry = &self.flow_loop_stack[index];
            if entry.file == query.file
                && entry.flow == flow
                && entry.key == key
                && !entry.types.is_empty()
            {
                let types = entry.types.clone();
                let serial = entry.serial;
                self.flow_memo.taint(serial);
                let union = self.get_union_or_evolving_array_type(
                    query,
                    &types,
                    tsc_types::UnionReduction::Literal,
                )?;
                return Ok(self.create_flow_type(union, true));
            }
        }
        let mut antecedent_types: Vec<TypeId> = Vec::new();
        let mut subtype_reduction = false;
        let mut first_antecedent_type: Option<FlowType> = None;
        for &antecedent in antecedents {
            let flow_type = if first_antecedent_type.is_none() {
                let first = self.get_type_at_flow_node(query, antecedent)?;
                if query.memo_aborted {
                    return Ok(first);
                }
                first_antecedent_type = Some(first);
                first
            } else {
                // Publish the partial union for the back-edge walk and
                // clear the flow-type cache: types computed mid-loop
                // are lower bounds and must not be cached (the first
                // non-negotiable). Pop + restore BEFORE `?` so an
                // abort unwind leaves no frame behind.
                let serial = self.flow_memo.next_serial();
                self.flow_loop_stack.push(FlowLoopEntry {
                    file: query.file,
                    flow,
                    key: key.clone(),
                    types: antecedent_types.clone(),
                    serial,
                });
                let save_flow_type_cache = self.take_flow_type_cache();
                let walked = self.get_type_at_flow_node(query, antecedent);
                self.restore_flow_type_cache(save_flow_type_cache);
                self.flow_loop_stack.pop();
                let flow_type = walked?;
                if query.memo_aborted {
                    return Ok(flow_type);
                }
                // The fixpoint may have been finalized during the
                // recursive walk (a nested query completed it).
                if let Some(cache) = self.flow_loop_caches.get(&(query.file, flow)) {
                    if let Some(&cached) = cache.get(&key) {
                        return Ok(FlowType::Type(cached));
                    }
                }
                flow_type
            };
            let ty = flow_type.get_type();
            if !antecedent_types.contains(&ty) {
                antecedent_types.push(ty);
            }
            if !self.is_type_subset_of(ty, query.initial_type)? {
                subtype_reduction = true;
            }
            // Reached the widest possible answer; no further pass can
            // widen it.
            if ty == query.declared_type {
                break;
            }
        }
        let result = self.get_union_or_evolving_array_type(
            query,
            &antecedent_types,
            if subtype_reduction {
                tsc_types::UnionReduction::Subtype
            } else {
                tsc_types::UnionReduction::Literal
            },
        )?;
        if first_antecedent_type.is_some_and(FlowType::is_incomplete) {
            // The second non-negotiable: never cache while incomplete.
            return Ok(self.create_flow_type(result, true));
        }
        self.flow_loop_caches
            .get_or_default((query.file, flow))
            .insert(key, result);
        Ok(FlowType::Type(result))
    }

    /// tsc-port: getOrSetCacheKey @6.0.3
    /// tsc-hash: e224dd54f074c1f3304e88be454bdbbd8ae9105ce337bfb6b83b6d39ce4beef7
    /// tsc-span: _tsc.js:70413-70419
    fn get_or_set_cache_key(&mut self, query: &mut FlowQuery) -> CheckResult<Option<FlowCacheKey>> {
        if let Some(key) = &query.key {
            return Ok(key.clone());
        }
        // A synthetic destructuring chain keys as tsc's synthetic
        // node does: the base access's key with each accessed name
        // appended (getFlowCacheKey's access arm per level). A
        // this-rooted chain keys from the ThisKeyword arm's base
        // (69414 "0|…") — the container node's own kind never keys.
        let base_key = if query.synthetic_this_root {
            Some(FlowCacheKey::this(
                query.flow_container,
                query.declared_type,
                query.initial_type,
            ))
        } else {
            self.get_flow_cache_key(
                query.reference,
                query.declared_type,
                query.initial_type,
                query.flow_container,
            )?
        };
        let key = match (&query.synthetic_props, base_key) {
            (Some(props), Some(mut base_key)) => {
                let suffix = base_key.suffix_mut();
                suffix.push('.');
                for (index, property) in props.iter().enumerate() {
                    if index != 0 {
                        suffix.push('.');
                    }
                    suffix.push_js(property.as_js());
                }
                Some(base_key)
            }
            (Some(_), None) => None,
            (None, base_key) => base_key,
        };
        query.key = Some(key.clone());
        Ok(key)
    }

    /// tsc-port: getFlowCacheKey @6.0.3
    /// tsc-hash: 680d4522c23b10729b148621ff3f5b43e22e5a17351b666d2ef862ede1d455ed
    /// tsc-span: _tsc.js:69407-69447
    ///
    /// Build the numeric root lazily, then append accessed names in their original order.
    fn get_flow_cache_key(
        &mut self,
        node: NodeId,
        declared_type: TypeId,
        initial_type: TypeId,
        flow_container: Option<NodeId>,
    ) -> CheckResult<Option<FlowCacheKey>> {
        match self.kind_of(node) {
            SyntaxKind::Identifier if !self.is_this_in_type_query(node) => {
                Ok(self.get_resolved_symbol(node)?.map(|symbol| {
                    FlowCacheKey::Root(FlowKeyPrefix::Fields([
                        flow_container.map_or(u32::MAX, NodeId::index),
                        declared_type.index(),
                        initial_type.index(),
                        symbol.index(),
                    ]))
                }))
            }
            // The this-in-type-query Identifier falls through to the
            // ThisKeyword arm, exactly as tsc's switch does.
            SyntaxKind::Identifier | SyntaxKind::ThisKeyword => Ok(Some(FlowCacheKey::this(
                flow_container,
                declared_type,
                initial_type,
            ))),
            SyntaxKind::NonNullExpression => {
                let Some(data) = self.record_of(node).as_non_null_expression() else {
                    return Ok(None);
                };
                match data.expression {
                    Some(expression) => self.get_flow_cache_key(
                        expression,
                        declared_type,
                        initial_type,
                        flow_container,
                    ),
                    None => Ok(None),
                }
            }
            SyntaxKind::ParenthesizedExpression => {
                let Some(data) = self.record_of(node).as_parenthesized_expression() else {
                    return Ok(None);
                };
                match data.expression {
                    Some(expression) => self.get_flow_cache_key(
                        expression,
                        declared_type,
                        initial_type,
                        flow_container,
                    ),
                    None => Ok(None),
                }
            }
            SyntaxKind::QualifiedName => {
                let Some(data) = self.record_of(node).as_qualified_name() else {
                    return Ok(None);
                };
                let (Some(left), Some(right)) = (data.left, data.right) else {
                    return Ok(None);
                };
                let Some(left_key) =
                    self.get_flow_cache_key(left, declared_type, initial_type, flow_container)?
                else {
                    return Ok(None);
                };
                let Some(right_text) = self.escaped_text_of(Some(right)) else {
                    return Ok(None);
                };
                let mut key = left_key;
                let suffix = key.suffix_mut();
                suffix.push('.');
                suffix.push_str(right_text);
                Ok(Some(key))
            }
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
                let expression = match self.data_of(node) {
                    NodeData::PropertyAccessExpression(data) => data.expression,
                    NodeData::ElementAccessExpression(data) => data.expression,
                    _ => None,
                };
                let Some(expression) = expression else {
                    return Ok(None);
                };
                if let Some(prop_name) = self.get_accessed_property_name(node)? {
                    let Some(key) = self.get_flow_cache_key(
                        expression,
                        declared_type,
                        initial_type,
                        flow_container,
                    )?
                    else {
                        return Ok(None);
                    };
                    let mut key = key;
                    let suffix = key.suffix_mut();
                    suffix.push('.');
                    suffix.push_js(prop_name.as_js());
                    return Ok(Some(key));
                }
                if self.kind_of(node) == SyntaxKind::ElementAccessExpression {
                    let argument = match self.data_of(node) {
                        NodeData::ElementAccessExpression(data) => data.argument_expression,
                        _ => None,
                    };
                    if let Some(argument) = argument {
                        if self.kind_of(argument) == SyntaxKind::Identifier {
                            if let Some(symbol) = self.get_resolved_symbol(argument)? {
                                if self.is_constant_variable(symbol)
                                    || (self.is_parameter_or_mutable_local_variable(symbol)
                                        && !self.is_symbol_assigned(symbol)?)
                                {
                                    let Some(key) = self.get_flow_cache_key(
                                        expression,
                                        declared_type,
                                        initial_type,
                                        flow_container,
                                    )?
                                    else {
                                        return Ok(None);
                                    };
                                    let mut key = key;
                                    let suffix = key.suffix_mut();
                                    suffix.push_str(".@");
                                    suffix.push_str(&symbol.index().to_string());
                                    return Ok(Some(key));
                                }
                            }
                        }
                    }
                }
                Ok(None)
            }
            SyntaxKind::ObjectBindingPattern
            | SyntaxKind::ArrayBindingPattern
            | SyntaxKind::FunctionDeclaration
            | SyntaxKind::FunctionExpression
            | SyntaxKind::ArrowFunction
            | SyntaxKind::MethodDeclaration => Ok(Some(FlowCacheKey::Root(FlowKeyPrefix::Node(
                node,
                declared_type,
            )))),
            _ => Ok(None),
        }
    }

    /// tsc-port: getUnionOrEvolvingArrayType @6.0.3
    /// tsc-hash: 1bcdcc9a640a41919d106cc96d516819da508516e1aeb44c9d4117a555b4a9df
    /// tsc-span: _tsc.js:70756-70765
    ///
    /// The JOIN's union: an all-evolving-array list joins element
    /// types into one evolving array; otherwise the members finalize,
    /// union, recombine `{}|null|undefined` back to unknown, and a
    /// member-identical union answers the IDENTICAL declaredType
    /// object (identity preservation feeds the branch short-circuit).
    fn get_union_or_evolving_array_type(
        &mut self,
        query: &FlowQuery,
        types: &[TypeId],
        subtype_reduction: tsc_types::UnionReduction,
    ) -> CheckResult<TypeId> {
        if self.is_evolving_array_type_list(types) {
            let element_types: Vec<TypeId> = types
                .iter()
                .map(|&ty| self.get_element_type_of_evolving_array_type(ty))
                .collect();
            let union =
                self.get_union_type_ex(&element_types, tsc_types::UnionReduction::Literal)?;
            return Ok(self.get_evolving_array_type(union));
        }
        let mut finalized = Vec::with_capacity(types.len());
        for &ty in types {
            finalized.push(self.finalize_evolving_array_type(ty)?);
        }
        let union = self.get_union_type_ex(&finalized, subtype_reduction)?;
        let result = self.recombine_unknown_type(union);
        if result != query.declared_type
            && self.tables.flags_of(result).intersects(TypeFlags::UNION)
            && self
                .tables
                .flags_of(query.declared_type)
                .intersects(TypeFlags::UNION)
        {
            let TypeData::Union {
                types: result_types,
                ..
            } = &self.tables.type_of(result).data
            else {
                unreachable!("union flag implies union data");
            };
            let TypeData::Union {
                types: declared_types,
                ..
            } = &self.tables.type_of(query.declared_type).data
            else {
                unreachable!("union flag implies union data");
            };
            if result_types == declared_types {
                return Ok(query.declared_type);
            }
        }
        Ok(result)
    }

    /// tsc-port: getTypeAtFlowArrayMutation @6.0.3
    /// tsc-hash: deb98a2cbf7993883c992363c63d80d5c290ac8fbaddae91e5ddfb9c684730b3
    /// tsc-span: _tsc.js:70588-70613
    fn get_type_at_flow_array_mutation(
        &mut self,
        query: &mut FlowQuery,
        flow_node: &FlowNode,
    ) -> CheckResult<Option<FlowType>> {
        if query.declared_type != self.tables.intrinsics.auto
            && !self.is_auto_array_type(query.declared_type)
        {
            return Ok(None);
        }
        let node = flow_node
            .payload_node()
            .expect("ARRAY_MUTATION flow nodes carry a node payload (binder flow.rs)");
        // CallExpression: `a.push(...)`/`a.unshift(...)` — the
        // receiver is node.expression.expression; otherwise the
        // element write `a[i] = ...` — node.left.expression.
        let (expr, call_arguments, element_write) = match self.data_of(node) {
            NodeData::CallExpression(data) => {
                let receiver = data
                    .expression
                    .and_then(|callee| self.access_expression_of(callee));
                (receiver, data.arguments, None)
            }
            NodeData::BinaryExpression(data) => {
                let left = data.left;
                let receiver = left.and_then(|left| self.access_expression_of(left));
                let argument = left.and_then(|left| self.element_access_argument_of(left));
                (receiver, None, Some((argument, data.right)))
            }
            _ => (None, None, None),
        };
        let Some(expr) = expr else {
            return Ok(None);
        };
        let candidate = self.get_reference_candidate(expr);
        if !self.is_matching_query_reference(query, candidate)? {
            return Ok(None);
        }
        let antecedent = plain_flow_antecedent(flow_node);
        let flow_type = self.get_type_at_flow_node(query, antecedent)?;
        if query.memo_aborted {
            return Ok(Some(flow_type));
        }
        let ty = flow_type.get_type();
        if !self
            .tables
            .object_flags_of(ty)
            .intersects(tsc_types::ObjectFlags::EVOLVING_ARRAY)
        {
            return Ok(Some(flow_type));
        }
        let mut evolved = ty;
        if let Some(arguments) = call_arguments {
            for argument in self.nodes_of(Some(arguments)) {
                evolved = self.add_evolving_array_element_type(evolved, argument)?;
            }
        } else if let Some((argument, right)) = element_write {
            let (Some(argument), Some(right)) = (argument, right) else {
                return Ok(Some(flow_type));
            };
            let index_type = self.get_context_free_type_of_expression(argument)?;
            if self.is_type_assignable_to_kind(
                index_type,
                TypeFlags::NUMBER_LIKE,
                /*strict*/ false,
            )? {
                evolved = self.add_evolving_array_element_type(evolved, right)?;
            }
        }
        Ok(Some(if evolved == ty {
            flow_type
        } else {
            self.create_flow_type(evolved, flow_type.is_incomplete())
        }))
    }

    // ---- reachability (6.6) ----

    /// tsc-port: isReachableFlowNode @6.0.3
    /// tsc-hash: 53516d2070f9cc88e8f8628e42da319584859572a57db01f35d0307a0a90a354
    /// tsc-span: _tsc.js:70240-70249
    ///
    /// The worker + the single-entry memo update (tsc writes
    /// lastFlowNode AFTER the walk — the worker's own top-of-loop
    /// consult sees the PREVIOUS query's entry). Fallible tsrs-side:
    /// the Call arm's effects consult resolves body inference for
    /// real (m6 7.6) but its signature resolution can still unwind;
    /// Err leaves both memos unwritten, so no undecided verdict
    /// outlives the failed walk.
    pub(crate) fn is_reachable_flow_node(
        &mut self,
        file: usize,
        flow: FlowId,
    ) -> CheckResult<bool> {
        if self.last_flow_node == Some((file, flow)) {
            return Ok(self.last_flow_node_reachable);
        }
        let arena = self.binder.flow_arena(file);
        let result = self.is_reachable_flow_node_worker(file, arena, flow, false)?;
        self.last_flow_node = Some((file, flow));
        self.last_flow_node_reachable = result;
        Ok(result)
    }

    /// tsc-port: isFalseExpression @6.0.3
    /// tsc-hash: 51793c17d5ebe4d6c317e3702da5258a5b39749dacdf78398b78acc35f4c019f
    /// tsc-span: _tsc.js:70250-70257
    ///
    /// tsc passes skipParentheses excludeJSDocTypeAssertions=true; the
    /// evaluator's paren-only skip is exact for TS sources (a JSDoc
    /// type assertion is a JS-file parse shape, and the checked band
    /// is TS) — same collapse as the evaluator's own header notes.
    fn is_false_expression(&self, expr: NodeId) -> bool {
        let node = self.skip_parentheses(expr);
        match self.kind_of(node) {
            SyntaxKind::FalseKeyword => true,
            SyntaxKind::BinaryExpression => {
                let Some(data) = self.record_of(node).as_binary_expression() else {
                    return false;
                };
                let (Some(left), Some(operator), Some(right)) =
                    (data.left, data.operator_token, data.right)
                else {
                    return false;
                };
                match self.kind_of(operator) {
                    SyntaxKind::AmpersandAmpersandToken => {
                        self.is_false_expression(left) || self.is_false_expression(right)
                    }
                    SyntaxKind::BarBarToken => {
                        self.is_false_expression(left) && self.is_false_expression(right)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// tsc-port: isReachableFlowNodeWorker @6.0.3
    /// tsc-hash: ecda265059756d8e54e8674c4147c48d359376f41a068ab76ceb5bafd6c70775
    /// tsc-span: _tsc.js:70258-70327
    ///
    /// Straight-line runs iterate; BranchLabel antecedents and the
    /// Shared-memo compute recurse like tsc (depth is branch-nesting,
    /// not statement count — the 6.3 join walk set the precedent).
    /// LOOP_LABEL takes antecedents[0], the entry edge, so back-edges
    /// never cycle the walk (and the Shared miss-compute cannot
    /// re-enter itself). Label reads are override-aware
    /// (flow_label_antecedents); the ReduceLabel arm invalidates the
    /// single-entry memo like tsc (70312) and restores the swap on Ok
    /// AND on unwind. The Shared arm's noCacheCheck reset falls
    /// through into the SAME iteration's arm dispatch (tsc 70274 —
    /// only the NEXT shared node consults the memo again).
    fn is_reachable_flow_node_worker(
        &mut self,
        file: usize,
        arena: &FlowArena,
        mut flow: FlowId,
        mut no_cache_check: bool,
    ) -> CheckResult<bool> {
        // The file's graph is fixed for this walk. Read each node once,
        // but consult the current label overrides and last result on
        // every iteration, including after calls back into the checker.
        let nodes = arena.nodes();
        loop {
            if self.last_flow_node == Some((file, flow)) {
                return Ok(self.last_flow_node_reachable);
            }
            let flow_node = &nodes[flow.index() as usize];
            let flags = flow_node.flags;
            if flags.intersects(FlowFlags::SHARED) {
                // tsgo isReachableFlowNodeWorker (checker/flow.go:2528-2537):
                // a shared node's reachability is cached only while no
                // ReduceLabel narrows a label's antecedents.
                if !no_cache_check && self.reduce_label_overrides().is_empty() {
                    if let Some(reachable) = self.flow_node_reachable.get(&(file, flow)) {
                        return Ok(reachable);
                    }
                    let reachable = self.is_reachable_flow_node_worker(file, arena, flow, true)?;
                    self.flow_node_reachable.insert((file, flow), reachable);
                    return Ok(reachable);
                }
                no_cache_check = false;
            }
            if flags.intersects(
                FlowFlags::ASSIGNMENT | FlowFlags::CONDITION | FlowFlags::ARRAY_MUTATION,
            ) {
                flow = plain_flow_antecedent(flow_node);
            } else if flags.intersects(FlowFlags::CALL) {
                let node = flow_node
                    .payload_node()
                    .expect("CALL flow nodes carry a node payload (binder flow.rs)");
                if let Some(signature) = self.get_effects_signature(node)? {
                    if let Some(predicate) = self.get_type_predicate_of_signature(signature)? {
                        if predicate.kind == crate::narrow::TypePredicateKind::AssertsIdentifier
                            && predicate.ty.is_none()
                        {
                            let arguments = match self.data_of(node) {
                                NodeData::CallExpression(data) => data.arguments,
                                _ => None,
                            };
                            let argument = usize::try_from(predicate.parameter_index)
                                .ok()
                                .and_then(|index| {
                                    arguments.and_then(|arguments| {
                                        self.binder.node_array(arguments).nodes.get(index).copied()
                                    })
                                });
                            if argument.is_some_and(|argument| self.is_false_expression(argument)) {
                                return Ok(false);
                            }
                        }
                    }
                    let return_type = self.get_return_type_of_signature(signature)?;
                    if self
                        .tables
                        .flags_of(return_type)
                        .intersects(TypeFlags::NEVER)
                    {
                        return Ok(false);
                    }
                }
                flow = plain_flow_antecedent(flow_node);
            } else if flags.intersects(FlowFlags::BRANCH_LABEL) {
                for &antecedent in self
                    .flow_label_antecedents_from(file, arena, flow, flow_node)
                    .iter()
                {
                    if self.is_reachable_flow_node_worker(file, arena, antecedent, false)? {
                        return Ok(true);
                    }
                }
                return Ok(false);
            } else if flags.intersects(FlowFlags::LOOP_LABEL) {
                let antecedents = self.flow_label_antecedents_from(file, arena, flow, flow_node);
                match antecedents.first() {
                    Some(&entry_edge) => flow = entry_edge,
                    None => return Ok(false),
                }
            } else if flags.intersects(FlowFlags::SWITCH_CLAUSE) {
                let FlowData::SwitchClause {
                    switch_statement,
                    clause_start,
                    clause_end,
                } = arena.payload(flow)
                else {
                    unreachable!("SWITCH_CLAUSE flag implies SwitchClause payload");
                };
                if clause_start == clause_end
                    && self.is_exhaustive_switch_statement(Some(switch_statement))?
                {
                    return Ok(false);
                }
                flow = plain_flow_antecedent(flow_node);
            } else if flags.intersects(FlowFlags::REDUCE_LABEL) {
                self.last_flow_node = None;
                let FlowData::ReduceLabel { target, .. } = arena.payload(flow) else {
                    unreachable!("REDUCE_LABEL flag implies ReduceLabel payload");
                };
                let antecedent = plain_flow_antecedent(flow_node);
                let saved = self.replace_reduce_label((file, target), Some(flow));
                let result = self.is_reachable_flow_node_worker(file, arena, antecedent, false);
                self.replace_reduce_label((file, target), saved);
                return result;
            } else {
                return Ok(!flags.intersects(FlowFlags::UNREACHABLE));
            }
        }
    }

    /// tsc-port: isPostSuperFlowNode @6.0.3
    /// tsc-hash: 0edceaee699e7100a0c8ce874b9f936b8ae50780e955f687f0a82a5a1975dd8b
    /// tsc-span: _tsc.js:70328-70373
    ///
    /// A path is post-super only when every branch reaching the
    /// reference has crossed a `super()` call. Straight-line nodes
    /// iterate, BranchLabel recursively requires every antecedent,
    /// and LoopLabel follows only its entry edge. ReduceLabel uses the
    /// same immutable-arena override as the reachability/type walks.
    pub(crate) fn is_post_super_flow_node(
        &mut self,
        file: usize,
        mut flow: FlowId,
        mut no_cache_check: bool,
    ) -> bool {
        loop {
            let flags = self.flow_flags_of(file, flow);
            if flags.intersects(FlowFlags::SHARED) {
                if !no_cache_check {
                    if let Some(post_super) = self.flow_node_post_super.get(&(file, flow)) {
                        return post_super;
                    }
                    let post_super = self.is_post_super_flow_node(file, flow, true);
                    self.flow_node_post_super.insert((file, flow), post_super);
                    return post_super;
                }
                no_cache_check = false;
            }
            if flags.intersects(
                FlowFlags::ASSIGNMENT
                    | FlowFlags::CONDITION
                    | FlowFlags::ARRAY_MUTATION
                    | FlowFlags::SWITCH_CLAUSE,
            ) {
                flow = self.flow_antecedent(file, flow);
            } else if flags.intersects(FlowFlags::CALL) {
                let call = self
                    .flow_payload_node(file, flow)
                    .expect("CALL flow nodes carry a node payload (binder flow.rs)");
                let is_super_call = matches!(
                    self.data_of(call),
                    NodeData::CallExpression(data)
                        if data.expression.is_some_and(|expression| {
                            self.kind_of(expression) == SyntaxKind::SuperKeyword
                        })
                );
                if is_super_call {
                    return true;
                }
                flow = self.flow_antecedent(file, flow);
            } else if flags.intersects(FlowFlags::BRANCH_LABEL) {
                for &antecedent in self.flow_label_antecedents(file, flow).iter() {
                    if !self.is_post_super_flow_node(file, antecedent, false) {
                        return false;
                    }
                }
                return true;
            } else if flags.intersects(FlowFlags::LOOP_LABEL) {
                flow = *self
                    .flow_label_antecedents(file, flow)
                    .first()
                    .expect("LOOP_LABEL flow nodes carry an entry antecedent");
            } else if flags.intersects(FlowFlags::REDUCE_LABEL) {
                let FlowData::ReduceLabel { target, .. } =
                    self.binder.file(file).flow.payload(flow)
                else {
                    unreachable!("REDUCE_LABEL flag implies ReduceLabel payload");
                };
                let antecedent = self.flow_antecedent(file, flow);
                let saved = self.replace_reduce_label((file, target), Some(flow));
                let result = self.is_post_super_flow_node(file, antecedent, false);
                self.replace_reduce_label((file, target), saved);
                return result;
            } else {
                return flags.intersects(FlowFlags::UNREACHABLE);
            }
        }
    }

    // ---- initial/assigned types (the assignment arm's inputs) ----

    /// tsc-port: getInitialOrAssignedType @6.0.3
    /// tsc-hash: e3070980824824baba9d0cf8ac38e6320def32d5a76c367122e85d4ec9d61ab8
    /// tsc-span: _tsc.js:70495-70501
    fn get_initial_or_assigned_type(
        &mut self,
        query: &mut FlowQuery,
        node: NodeId,
    ) -> CheckResult<TypeId> {
        let ty = if matches!(
            self.kind_of(node),
            SyntaxKind::VariableDeclaration | SyntaxKind::BindingElement
        ) {
            self.get_initial_type(node)?
        } else {
            self.get_assigned_type(node)?
        };
        if query.synthetic_props.is_some() {
            // tsc probes the synthetic node's shape here
            // (isConstraintPosition on its parent = the destructuring
            // element, contextual-type probes on the synthetic
            // access): both come out false for the factory node, so
            // the substitution never applies and tsc's answer is
            // `ty`.
            return Ok(ty);
        }
        let (narrowable, position_read) = self.get_narrowable_type_for_reference_with_position(
            ty,
            query.reference,
            CheckMode::NORMAL,
        )?;
        if position_read {
            self.flow_memo.taint_reference(query.walk_floor);
        }
        Ok(narrowable)
    }

    /// Property-symbol reads depend on this reference node, beyond the
    /// structure that a later memo key can describe.
    pub(crate) fn is_constant_reference_of_walk(&mut self, query: &FlowQuery) -> CheckResult<bool> {
        if matches!(
            self.kind_of(query.reference),
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression
        ) {
            self.flow_memo.taint_reference(query.walk_floor);
        }
        self.is_constant_reference(query.reference)
    }

    /// tsc-port: getInitialType @6.0.3
    /// tsc-hash: 63033c68f243136b5462ad09aaf856d03ec8fd66970c852a4e68c3ad3e30b8b1
    /// tsc-span: _tsc.js:69905-69907
    fn get_initial_type(&mut self, node: NodeId) -> CheckResult<TypeId> {
        if self.kind_of(node) == SyntaxKind::VariableDeclaration {
            self.get_initial_type_of_variable_declaration(node)
        } else {
            self.get_initial_type_of_binding_element(node)
        }
    }

    /// tsc-port: getInitialTypeOfVariableDeclaration @6.0.3
    /// tsc-hash: 5c0b40fb58b0730526a9d0f16bc128e96ad5aec0ac305aadabe5d69de62515a0
    /// tsc-span: _tsc.js:69893-69904
    fn get_initial_type_of_variable_declaration(&mut self, node: NodeId) -> CheckResult<TypeId> {
        let initializer = match self.record_of(node).as_variable_declaration() {
            Some(data) => data.initializer,
            _ => None,
        };
        if let Some(initializer) = initializer {
            return self.get_type_of_initializer(initializer);
        }
        let grand = self
            .parent_of(node)
            .and_then(|parent| self.parent_of(parent));
        match grand.map(|grand| self.kind_of(grand)) {
            Some(SyntaxKind::ForInStatement) => Ok(self.tables.intrinsics.string),
            Some(SyntaxKind::ForOfStatement) => {
                self.check_right_hand_side_of_for_of(grand.expect("matched Some above"))
            }
            _ => Ok(self.tables.intrinsics.error),
        }
    }

    // (getTypeOfInitializer lives in functions.rs — the 5.x
    // definite-assignment family landed it; consumed as-is.)

    /// tsc-port: getInitialTypeOfBindingElement @6.0.3
    /// tsc-hash: 82b8468d8756e72241395057d7afda23261a7eaf66b366e487a69a7c69d65c04
    /// tsc-span: _tsc.js:69883-69888
    fn get_initial_type_of_binding_element(&mut self, node: NodeId) -> CheckResult<TypeId> {
        let Some(pattern) = self.parent_of(node) else {
            return Ok(self.tables.intrinsics.error);
        };
        let Some(pattern_parent) = self.parent_of(pattern) else {
            return Ok(self.tables.intrinsics.error);
        };
        let parent_type = self.get_initial_type(pattern_parent)?;
        let (property_name, name, dot_dot_dot, initializer) = match self.data_of(node) {
            NodeData::BindingElement(data) => (
                data.property_name,
                data.name,
                data.dot_dot_dot_token.is_some(),
                data.initializer,
            ),
            _ => (None, None, false, None),
        };
        let ty = if self.kind_of(pattern) == SyntaxKind::ObjectBindingPattern {
            let Some(name) = property_name.or(name) else {
                return Ok(self.tables.intrinsics.error);
            };
            self.get_type_of_destructured_property(parent_type, name)?
        } else if !dot_dot_dot {
            let elements = match self.data_of(pattern) {
                NodeData::ArrayBindingPattern(data) => data.elements,
                NodeData::ObjectBindingPattern(data) => data.elements,
                _ => None,
            };
            let index = elements.and_then(|elements| {
                self.binder
                    .node_array(elements)
                    .nodes
                    .iter()
                    .position(|&element| element == node)
            });
            let Some(index) = index else {
                return Ok(self.tables.intrinsics.error);
            };
            self.get_type_of_destructured_array_element(parent_type, index)?
        } else {
            self.get_type_of_destructured_spread_expression(parent_type)?
        };
        self.get_type_with_default(ty, initializer)
    }

    /// tsc-port: getAssignedType @6.0.3
    /// tsc-hash: b4b5f7b8b74b9996686651b4ad2a673a3725780eac0b37b285203430a9074a34
    /// tsc-span: _tsc.js:69861-69882
    fn get_assigned_type(&mut self, node: NodeId) -> CheckResult<TypeId> {
        let Some(parent) = self.parent_of(node) else {
            return Ok(self.tables.intrinsics.error);
        };
        match self.kind_of(parent) {
            SyntaxKind::ForInStatement => Ok(self.tables.intrinsics.string),
            SyntaxKind::ForOfStatement => self.check_right_hand_side_of_for_of(parent),
            SyntaxKind::BinaryExpression => self.get_assigned_type_of_binary_expression(parent),
            SyntaxKind::DeleteExpression => Ok(self.tables.intrinsics.undefined),
            SyntaxKind::ArrayLiteralExpression => {
                self.get_assigned_type_of_array_literal_element(parent, node)
            }
            SyntaxKind::SpreadElement => self.get_assigned_type_of_spread_expression(parent),
            SyntaxKind::PropertyAssignment => self.get_assigned_type_of_property_assignment(parent),
            SyntaxKind::ShorthandPropertyAssignment => {
                self.get_assigned_type_of_shorthand_property_assignment(parent)
            }
            _ => Ok(self.tables.intrinsics.error),
        }
    }

    /// tsc-port: getAssignedTypeOfBinaryExpression @6.0.3
    /// tsc-hash: 6e0d133270223aacd7bb19fb670e68264e38741db9a130f01e77113ecb5ada3d
    /// tsc-span: _tsc.js:69842-69845
    fn get_assigned_type_of_binary_expression(&mut self, node: NodeId) -> CheckResult<TypeId> {
        let parent = self.parent_of(node);
        let is_destructuring_default_assignment = match parent.map(|parent| self.kind_of(parent)) {
            Some(SyntaxKind::ArrayLiteralExpression) => {
                self.is_destructuring_assignment_target(parent.expect("matched Some above"))
            }
            Some(SyntaxKind::PropertyAssignment) => {
                let grand = parent.and_then(|parent| self.parent_of(parent));
                grand.is_some_and(|grand| self.is_destructuring_assignment_target(grand))
            }
            _ => false,
        };
        let right = match self.data_of(node) {
            NodeData::BinaryExpression(data) => data.right,
            _ => None,
        };
        let Some(right) = right else {
            return Ok(self.tables.intrinsics.error);
        };
        if is_destructuring_default_assignment {
            let assigned = self.get_assigned_type(node)?;
            self.get_type_with_default(assigned, Some(right))
        } else {
            self.get_type_of_expression(right)
        }
    }

    // (isDestructuringAssignmentTarget lives in expr.rs — consumed
    // as-is.)

    /// tsc-port: getAssignedTypeOfArrayLiteralElement @6.0.3
    /// tsc-hash: 81098c3c6834de6d1de1ff1195bd70b934988966adfa1864ae6f331ccfe03fda
    /// tsc-span: _tsc.js:69849-69851
    fn get_assigned_type_of_array_literal_element(
        &mut self,
        node: NodeId,
        element: NodeId,
    ) -> CheckResult<TypeId> {
        let elements = match self.data_of(node) {
            NodeData::ArrayLiteralExpression(data) => data.elements,
            _ => None,
        };
        let index = elements.and_then(|elements| {
            self.binder
                .node_array(elements)
                .nodes
                .iter()
                .position(|&e| e == element)
        });
        let Some(index) = index else {
            return Ok(self.tables.intrinsics.error);
        };
        let assigned = self.get_assigned_type(node)?;
        self.get_type_of_destructured_array_element(assigned, index)
    }

    /// tsc-port: getAssignedTypeOfSpreadExpression @6.0.3
    /// tsc-hash: e93d0e7815a6cd70a1eb5b2205b04f19c38e2564059de6fcf55e4b3e8e64c601
    /// tsc-span: _tsc.js:69852-69854
    fn get_assigned_type_of_spread_expression(&mut self, node: NodeId) -> CheckResult<TypeId> {
        let Some(parent) = self.parent_of(node) else {
            return Ok(self.tables.intrinsics.error);
        };
        let assigned = self.get_assigned_type(parent)?;
        self.get_type_of_destructured_spread_expression(assigned)
    }

    /// tsc-port: getAssignedTypeOfPropertyAssignment @6.0.3
    /// tsc-hash: 1244de4b452537a0da4b8aa1c154266e9e8df9afc185d59c45ea739dbdb0d6b6
    /// tsc-span: _tsc.js:69855-69857
    fn get_assigned_type_of_property_assignment(&mut self, node: NodeId) -> CheckResult<TypeId> {
        let Some(parent) = self.parent_of(node) else {
            return Ok(self.tables.intrinsics.error);
        };
        let name = match self.data_of(node) {
            NodeData::PropertyAssignment(data) => data.name,
            NodeData::ShorthandPropertyAssignment(data) => data.name,
            _ => None,
        };
        let Some(name) = name else {
            return Ok(self.tables.intrinsics.error);
        };
        let assigned = self.get_assigned_type(parent)?;
        self.get_type_of_destructured_property(assigned, name)
    }

    /// tsc-port: getAssignedTypeOfShorthandPropertyAssignment @6.0.3
    /// tsc-hash: c048892f3d80b805148217d97d9c203adb1822c18a5c8bc555f35abb9affb571
    /// tsc-span: _tsc.js:69858-69860
    fn get_assigned_type_of_shorthand_property_assignment(
        &mut self,
        node: NodeId,
    ) -> CheckResult<TypeId> {
        let ty = self.get_assigned_type_of_property_assignment(node)?;
        let initializer = match self.data_of(node) {
            NodeData::ShorthandPropertyAssignment(data) => data.object_assignment_initializer,
            _ => None,
        };
        self.get_type_with_default(ty, initializer)
    }

    /// tsc-port: getTypeOfDestructuredProperty @6.0.3
    /// tsc-hash: b326b9dbfb5842004b39a1ff1fa66676ee9e5a8b507ee9a9f1bba7e56a5e2c0f
    /// tsc-span: _tsc.js:69813-69819
    fn get_type_of_destructured_property(
        &mut self,
        ty: TypeId,
        name: NodeId,
    ) -> CheckResult<TypeId> {
        let name_type = self.get_literal_type_from_property_name(name)?;
        let Some(text) = self.property_name_from_type_usable(name_type) else {
            return Ok(self.tables.intrinsics.error);
        };
        if let Some(prop_type) = self.get_type_of_property_of_type(ty, text)? {
            return Ok(prop_type);
        }
        let index_type = self.get_applicable_index_info_for_name(ty, text)?;
        let included = self.include_undefined_in_index_signature(index_type)?;
        Ok(included.unwrap_or(self.tables.intrinsics.error))
    }

    /// tsc-port: getTypeOfDestructuredArrayElement @6.0.3
    /// tsc-hash: 8c9781fd85428bafe766792b3ffa3a80e5e3eec826bf0dbfd4860fa83aa119e6
    /// tsc-span: _tsc.js:69820-69828
    fn get_type_of_destructured_array_element(
        &mut self,
        ty: TypeId,
        index: usize,
    ) -> CheckResult<TypeId> {
        if self.every_type_is_tuple_like(ty)? {
            if let Some(element) = self.get_tuple_element_type_for_flow(ty, index)? {
                return Ok(element);
            }
        }
        let undefined = self.tables.intrinsics.undefined;
        let iterated = self.check_iterated_type_or_element_type(
            tsc_types::IterationUse::DESTRUCTURING,
            ty,
            undefined,
            /*error_node*/ None,
        )?;
        let included = self.include_undefined_in_index_signature(Some(iterated))?;
        Ok(included.unwrap_or(self.tables.intrinsics.error))
    }

    /// The everyType(type, isTupleLikeType) composition — the union
    /// traversal with a fallible predicate (constraints.rs every_type
    /// takes an infallible one).
    /// tsrs-native: fallible-everyType instance.
    fn every_type_is_tuple_like(&mut self, ty: TypeId) -> CheckResult<bool> {
        let members: Vec<TypeId> = if self.tables.flags_of(ty).intersects(TypeFlags::UNION) {
            match &self.tables.type_of(ty).data {
                TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
                _ => unreachable!("union flag implies union data"),
            }
        } else {
            vec![ty]
        };
        for member in members {
            if !self.is_tuple_like_type(member)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// tsc-port: getTupleElementType @6.0.3
    /// tsc-hash: ef850f27e6c5dbe9558b5edb4dfefe99f3f78ee1f7eaa8d04549fd5b092c579f
    /// tsc-span: _tsc.js:67729-67738
    fn get_tuple_element_type_for_flow(
        &mut self,
        ty: TypeId,
        index: usize,
    ) -> CheckResult<Option<TypeId>> {
        let prop_type = self.get_type_of_property_of_type(ty, &index.to_string())?;
        if prop_type.is_some() {
            return Ok(prop_type);
        }
        if self.every_type(ty, |state, t| state.tables.is_tuple_type(t)) {
            let undefined_or_missing = self
                .options
                .no_unchecked_indexed_access
                .unwrap_or(false)
                .then_some(self.tables.intrinsics.undefined);
            return Ok(Some(self.get_tuple_element_type_out_of_start_count(
                ty,
                index,
                undefined_or_missing,
            )?));
        }
        Ok(None)
    }

    /// tsc-port: getTypeOfDestructuredSpreadExpression @6.0.3
    /// tsc-hash: d0d427e2d9e3fd54b82e148d1cb828841e27fb2904880c204460f11a9183c9a9
    /// tsc-span: _tsc.js:69833-69841
    fn get_type_of_destructured_spread_expression(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        let undefined = self.tables.intrinsics.undefined;
        let iterated = self.check_iterated_type_or_element_type(
            tsc_types::IterationUse::DESTRUCTURING,
            ty,
            undefined,
            /*error_node*/ None,
        )?;
        self.create_array_type(iterated, /*readonly*/ false)
    }

    /// tsc-port: getTypeWithDefault @6.0.3
    /// tsc-hash: c4b4fcb6572b5b2c45c647b0069654038cb5e114051e6dc0603a205e9e58fc1c
    /// tsc-span: _tsc.js:69810-69812
    fn get_type_with_default(
        &mut self,
        ty: TypeId,
        default_expression: Option<NodeId>,
    ) -> CheckResult<TypeId> {
        let Some(default_expression) = default_expression else {
            return Ok(ty);
        };
        let non_undefined = self.get_non_undefined_type(ty)?;
        let default_type = self.get_type_of_expression(default_expression)?;
        self.get_union_type_ex(
            &[non_undefined, default_type],
            tsc_types::UnionReduction::Literal,
        )
    }

    // ---- the assignment-reduced-type rule ----

    /// tsc-port: getAssignmentReducedType @6.0.3
    /// tsc-hash: 9c2e79d09c42d5e9a69ef07cc7808ea2716a843a2d049b1f61265e17fc7f09b9
    /// tsc-span: _tsc.js:69675-69684
    fn get_assignment_reduced_type(
        &mut self,
        declared: TypeId,
        assigned: TypeId,
    ) -> CheckResult<TypeId> {
        if declared == assigned {
            return Ok(declared);
        }
        if self.tables.flags_of(assigned).intersects(TypeFlags::NEVER) {
            return Ok(assigned);
        }
        let key = crate::state::CachedTypeKey::AssignmentReduced(declared, assigned);
        if let Some(cached) = self.get_cached_type(&key) {
            return Ok(cached);
        }
        let reduced = self.get_assignment_reduced_type_worker(declared, assigned)?;
        Ok(self.set_cached_type(key, reduced))
    }

    /// tsc-port: getAssignmentReducedTypeWorker @6.0.3
    /// tsc-hash: c70539bf7e2c687bfb647f0e23e68d527b658f555794d2b1335ab76c899a2b0e
    /// tsc-span: _tsc.js:69685-69689
    fn get_assignment_reduced_type_worker(
        &mut self,
        declared: TypeId,
        assigned: TypeId,
    ) -> CheckResult<TypeId> {
        let filtered = self.filter_type_with(declared, |state, t| {
            state.type_maybe_assignable_to(assigned, t)
        })?;
        let fresh_boolean = self
            .tables
            .flags_of(assigned)
            .intersects(TypeFlags::BOOLEAN_LITERAL)
            && self.tables.is_fresh_literal_type(assigned);
        let reduced = if fresh_boolean {
            self.map_type(
                filtered,
                &mut |state, t| Ok(Some(state.tables.get_fresh_type_of_literal_type(t))),
                /*no_reductions*/ false,
            )?
            .unwrap_or(filtered)
        } else {
            filtered
        };
        if self.is_type_assignable_to(assigned, reduced)? {
            Ok(reduced)
        } else {
            Ok(declared)
        }
    }

    /// tsc-port: typeMaybeAssignableTo @6.0.3
    /// tsc-hash: 28e858bc4a5c15238844526ffeaeb89e515bf1abf827546d148919d9cc33c71c
    /// tsc-span: _tsc.js:69664-69674
    fn type_maybe_assignable_to(&mut self, source: TypeId, target: TypeId) -> CheckResult<bool> {
        if !self.tables.flags_of(source).intersects(TypeFlags::UNION) {
            return self.is_type_assignable_to(source, target);
        }
        let members: Vec<TypeId> = match &self.tables.type_of(source).data {
            TypeData::Union { types, .. } => {
                let members = self.tables.list(*types);
                let ctx = crate::type_order::order_ctx!(self);
                if tsc_types::type_order::contains_type(&self.tables, ctx.order(), members, target)
                {
                    return Ok(true);
                }
                members.to_vec()
            }
            _ => unreachable!("union flag implies union data"),
        };
        for member in members {
            if self.is_type_assignable_to(member, target)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // ---- reference containment + candidates ----

    /// tsc-port: containsMatchingReference @6.0.3
    /// tsc-hash: 792f946d12e93e4bda7e12ed10bd21472ebfa560d5a58ca4d3798e674475d22c
    /// tsc-span: _tsc.js:69544-69552
    #[inline(never)]
    fn contains_matching_reference(&mut self, source: NodeId, target: NodeId) -> CheckResult<bool> {
        let mut source = source;
        while matches!(
            self.kind_of(source),
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression
        ) {
            let Some(expression) = self.access_expression_of(source) else {
                return Ok(false);
            };
            source = expression;
            if self.is_matching_reference(source, target)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// tsc-port: optionalChainContainsReference @6.0.3
    /// tsc-hash: 65b554fad85a6151c57fa295260765fcf8a0e52832d14a47c42a10e076d4205c
    /// tsc-span: _tsc.js:69553-69561
    pub(crate) fn optional_chain_contains_reference(
        &mut self,
        source: NodeId,
        target: NodeId,
    ) -> CheckResult<bool> {
        let mut source = source;
        loop {
            if !node_util::is_optional_chain(&Published, source) {
                return Ok(false);
            }
            let next = match self.data_of(source) {
                NodeData::PropertyAccessExpression(data) => data.expression,
                NodeData::ElementAccessExpression(data) => data.expression,
                NodeData::CallExpression(data) => data.expression,
                NodeData::NonNullExpression(data) => data.expression,
                _ => None,
            };
            let Some(next) = next else {
                return Ok(false);
            };
            source = next;
            if self.is_matching_reference(source, target)? {
                return Ok(true);
            }
        }
    }

    /// tsc-port: getReferenceCandidate @6.0.3
    /// tsc-hash: a2fb9d33d108f37f4cc17852884a58bc8ff23e81302c72d6c17d16f274694f3c
    /// tsc-span: _tsc.js:69911-69927
    /// A parenthesized expression a JSDoc `@type` cast types: tsgo's reparser
    /// wraps it in an `as` expression (reparser.go makeNewCast), which the
    /// control flow analysis does not look through, so `(/** @type {T} */
    /// (x)).p === 'a'` narrows neither `x` nor `x.p`.
    fn is_jsdoc_type_cast(&self, inner: NodeId) -> bool {
        self.reparsed_cast(inner)
            .is_some_and(|cast| cast.is_assertion)
    }

    pub(crate) fn get_reference_candidate(&self, node: NodeId) -> NodeId {
        match_record! { self.record_of(node), {
            as_parenthesized_expression(data) => {
                let Some(inner) = data.expression else {
                    return node;
                };
                if self.is_jsdoc_type_cast(inner) {
                    return node;
                }
                self.get_reference_candidate(inner)
            },
            as_binary_expression(data) => {
                let (left, right, operator) = (data.left, data.right, data.operator_token);
                let Some(operator) = operator else {
                    return node;
                };
                match self.kind_of(operator) {
                    SyntaxKind::EqualsToken
                    | SyntaxKind::BarBarEqualsToken
                    | SyntaxKind::AmpersandAmpersandEqualsToken
                    | SyntaxKind::QuestionQuestionEqualsToken => match left {
                        Some(left) => self.get_reference_candidate(left),
                        None => node,
                    },
                    SyntaxKind::CommaToken => match right {
                        Some(right) => self.get_reference_candidate(right),
                        None => node,
                    },
                    _ => node,
                }
            },
            _ => node,
        }}
    }

    /// tsc-port: getReferenceRoot @6.0.3
    /// tsc-hash: 20b35236e728c6c99463ecf9e08b756b5bdd371bea4cddde41072c860d2a6fb5
    /// tsc-span: _tsc.js:69928-69931
    /// Return the parent we inspected together with the root. Only a
    /// reference with a parent can be an array-operation target.
    #[inline]
    fn get_reference_root(&self, mut node: NodeId) -> Option<(NodeId, NodeId)> {
        loop {
            let parent = self.parent_of(node)?;
            let hop = match_record! { self.record_of(parent), {
                as_parenthesized_expression(_) => true,
                as_binary_expression(data) => {
                    match data.operator_token.map(|operator| self.kind_of(operator)) {
                        Some(SyntaxKind::EqualsToken) => data.left == Some(node),
                        Some(SyntaxKind::CommaToken) => data.right == Some(node),
                        _ => false,
                    }
                },
                _ => false,
            }};
            if !hop {
                return Some((node, parent));
            }
            node = parent;
        }
    }

    // ---- assignment-shape predicates ----

    /// tsc-port: isEmptyArrayAssignment @6.0.3
    /// tsc-hash: 0c0f3358c610a8cb1df1fb9e6b9ec4978a9f7eab447a635a34840ba1b5953483
    /// tsc-span: _tsc.js:69908-69910
    fn is_empty_array_assignment(&self, node: NodeId) -> bool {
        if self.kind_of(node) == SyntaxKind::VariableDeclaration {
            let initializer = match self.data_of(node) {
                NodeData::VariableDeclaration(data) => data.initializer,
                _ => None,
            };
            return initializer
                .is_some_and(|initializer| self.is_empty_array_literal_expr(initializer));
        }
        if self.kind_of(node) == SyntaxKind::BindingElement {
            return false;
        }
        let Some(parent) = self.parent_of(node) else {
            return false;
        };
        let right = match self.data_of(parent) {
            NodeData::BinaryExpression(data) => data.right,
            _ => None,
        };
        right.is_some_and(|right| self.is_empty_array_literal_expr(right))
    }

    /// tsc-port: isVarConstLike @6.0.3
    /// tsc-hash: c0803a735166c3246d683c39c34758f3f64d3bbc662a7d99ae6b7673538eb414
    /// tsc-span: _tsc.js:90557-90560
    /// (pub(crate): isConstantReference's binding-pattern arm consumes
    /// it since 6.6f.)
    pub(crate) fn is_var_const_like(&self, node: NodeId) -> bool {
        let block_scope_kind = self.get_combined_node_flags_cached(node).bits()
            & (NodeFlags::LET.bits() | NodeFlags::CONST.bits() | NodeFlags::USING.bits());
        block_scope_kind == NodeFlags::CONST.bits()
            || block_scope_kind == NodeFlags::USING.bits()
            || block_scope_kind == NodeFlags::AWAIT_USING.bits()
    }

    // ---- evolving (auto) arrays ----

    /// tsc-port: createEvolvingArrayType @6.0.3
    /// tsc-hash: e2b07f4bd3fcbc2966f008c395f9287c6f5761711cf2fff52b24ad4194d7b3b3
    /// tsc-span: _tsc.js:70073-70077
    fn create_evolving_array_type(&mut self, element_type: TypeId) -> TypeId {
        let id = self
            .tables
            .create_type(TypeFlags::OBJECT, TypeData::EvolvingArray { element_type });
        self.tables.type_mut(id).object_flags = tsc_types::ObjectFlags::EVOLVING_ARRAY;
        id
    }

    /// tsc-port: getEvolvingArrayType @6.0.3
    /// tsc-hash: e149735ee643cecc431c10f545d8809562de0b184eedfdded03f1aa112fa8e4d
    /// tsc-span: _tsc.js:70078-70080
    pub(crate) fn get_evolving_array_type(&mut self, element_type: TypeId) -> TypeId {
        if let Some(&cached) = self.evolving_array_types.get(&element_type) {
            return cached;
        }
        let created = self.create_evolving_array_type(element_type);
        self.evolving_array_types.insert(element_type, created);
        created
    }

    /// tsc-port: addEvolvingArrayElementType @6.0.3
    /// tsc-hash: 32a4fd3e4e26bfd2e736d04db7d89cbbe155c3cf49c02f7573eecc8b9fd2e38b
    /// tsc-span: _tsc.js:70081-70084
    fn add_evolving_array_element_type(
        &mut self,
        evolving: TypeId,
        node: NodeId,
    ) -> CheckResult<TypeId> {
        let context_free = self.get_context_free_type_of_expression(node)?;
        let base = self.get_base_type_of_literal_type(context_free)?;
        let element_type = self.get_regular_type_of_object_literal(base)?;
        let TypeData::EvolvingArray {
            element_type: current,
        } = self.tables.type_of(evolving).data
        else {
            unreachable!("add_evolving_array_element_type takes an evolving array");
        };
        if self.is_type_subset_of(element_type, current)? {
            return Ok(evolving);
        }
        let union =
            self.get_union_type_ex(&[current, element_type], tsc_types::UnionReduction::Literal)?;
        Ok(self.get_evolving_array_type(union))
    }

    /// tsc-port: createFinalArrayType @6.0.3
    /// tsc-hash: 38e822f7ad2f07312da4c233c5a17c089b61164ad3b8f2cbaae7e0e4cbb99b69
    /// tsc-span: _tsc.js:70085-70089
    fn create_final_array_type(&mut self, element_type: TypeId) -> CheckResult<TypeId> {
        if self
            .tables
            .flags_of(element_type)
            .intersects(TypeFlags::NEVER)
        {
            return self.auto_array_type();
        }
        let element = if self
            .tables
            .flags_of(element_type)
            .intersects(TypeFlags::UNION)
        {
            let members: Vec<TypeId> = match &self.tables.type_of(element_type).data {
                TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
                _ => unreachable!("union flag implies union data"),
            };
            self.get_union_type_ex(&members, tsc_types::UnionReduction::Subtype)?
        } else {
            element_type
        };
        self.create_array_type(element, /*readonly*/ false)
    }

    /// tsc-port: getFinalArrayType @6.0.3
    /// tsc-hash: 5de7069cbb107051b983ecbefcd3d6e654c367fc7b19efe74f11fec3ebb767af
    /// tsc-span: _tsc.js:70090-70092
    fn get_final_array_type(&mut self, evolving: TypeId) -> CheckResult<TypeId> {
        if let Some(&cached) = self.final_array_types.get(&evolving) {
            return Ok(cached);
        }
        let TypeData::EvolvingArray { element_type } = self.tables.type_of(evolving).data else {
            unreachable!("get_final_array_type takes an evolving array");
        };
        let created = self.create_final_array_type(element_type)?;
        self.final_array_types.insert(evolving, created);
        Ok(created)
    }

    /// tsc-port: finalizeEvolvingArrayType @6.0.3
    /// tsc-hash: 478346dca64679cb33da37deb844a147fcacbc763ccdc822558e1ecfcfca6901
    /// tsc-span: _tsc.js:70093-70095
    pub(crate) fn finalize_evolving_array_type(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if self
            .tables
            .object_flags_of(ty)
            .intersects(tsc_types::ObjectFlags::EVOLVING_ARRAY)
        {
            self.get_final_array_type(ty)
        } else {
            Ok(ty)
        }
    }

    /// tsc-port: getElementTypeOfEvolvingArrayType @6.0.3
    /// tsc-hash: 751aa5f1b4fa3e3c9e832085dddee81f03359bbfaa568d3e7bcf1a6391d2d94a
    /// tsc-span: _tsc.js:70096-70098
    pub(crate) fn get_element_type_of_evolving_array_type(&self, ty: TypeId) -> TypeId {
        if let TypeData::EvolvingArray { element_type } = self.tables.type_of(ty).data {
            element_type
        } else {
            self.tables.intrinsics.never
        }
    }

    /// tsc-port: isEvolvingArrayTypeList @6.0.3
    /// tsc-hash: b93ff435c92bb04a9225f07ba1f069517107c5a8d42957d9bbe12ddc7945c4f4
    /// tsc-span: _tsc.js:70099-70110
    pub(crate) fn is_evolving_array_type_list(&self, types: &[TypeId]) -> bool {
        let mut has_evolving_array_type = false;
        for &ty in types {
            if self.tables.flags_of(ty).intersects(TypeFlags::NEVER) {
                continue;
            }
            if !self
                .tables
                .object_flags_of(ty)
                .intersects(tsc_types::ObjectFlags::EVOLVING_ARRAY)
            {
                return false;
            }
            has_evolving_array_type = true;
        }
        has_evolving_array_type
    }

    /// tsc-port: isEvolvingArrayOperationTarget @6.0.3
    /// tsc-hash: 952c9cdadcc0204fcaa726dfc86ec9b7259039a58ab7349b77718a4e145f0875
    /// tsc-span: _tsc.js:70111-70117
    #[inline]
    pub(crate) fn is_evolving_array_operation_target(
        &mut self,
        node: NodeId,
        check_properties: bool,
    ) -> CheckResult<bool> {
        let Some((root, parent)) = self.get_reference_root(node) else {
            return Ok(false);
        };
        if check_properties && self.kind_of(parent) == SyntaxKind::PropertyAccessExpression {
            let name = match self.record_of(parent).as_property_access_expression() {
                Some(data) => data.name,
                _ => None,
            };
            let name_is_identifier =
                name.is_some_and(|name| self.kind_of(name) == SyntaxKind::Identifier);
            // Compare the names by identity without reading their text.
            let name_id = name.and_then(|name| self.identifier_name_of(name));
            let grand_is_call = self
                .parent_of(parent)
                .is_some_and(|grand| self.kind_of(grand) == SyntaxKind::CallExpression);
            // isPushOrUnshiftIdentifier (15983) folded into the match.
            let is_length_push_or_unshift = name_id == Some(tsc_types::known_name!("length"))
                || (grand_is_call
                    && name_is_identifier
                    && (name_id == Some(tsc_types::known_name!("push"))
                        || name_id == Some(tsc_types::known_name!("unshift"))));
            if is_length_push_or_unshift {
                return Ok(true);
            }
        }
        if let Some(data) = self.record_of(parent).as_element_access_expression() {
            let argument = data.argument_expression;
            if data.expression == Some(root) {
                let Some(grand) = self.parent_of(parent) else {
                    return Ok(false);
                };
                let (left, operator) = match self.record_of(grand).as_binary_expression() {
                    Some(data) => (data.left, data.operator_token),
                    _ => (None, None),
                };
                if operator
                    .is_some_and(|operator| self.kind_of(operator) == SyntaxKind::EqualsToken)
                    && left == Some(parent)
                    && self.get_assignment_target_kind(grand) == crate::expr::AssignmentKind::None
                {
                    if let Some(argument) = argument {
                        let index_type = self.get_type_of_expression(argument)?;
                        return self.is_type_assignable_to_kind(
                            index_type,
                            TypeFlags::NUMBER_LIKE,
                            /*strict*/ false,
                        );
                    }
                }
            }
        }
        Ok(false)
    }

    // ---- declared-type optionality (the checkIdentifier ladder) ----

    /// tsc-port: removeOptionalityFromDeclaredType @6.0.3
    /// tsc-hash: bf6f7efd9a22cf9d77a9e882414496b8dafc82e6dd53d3307c400084a7d1103c
    /// tsc-span: _tsc.js:71618-71621
    pub(crate) fn remove_optionality_from_declared_type(
        &mut self,
        declared_type: TypeId,
        declaration: NodeId,
    ) -> CheckResult<TypeId> {
        let strict_null_checks = self
            .options
            .strict_option_value(self.options.strict_null_checks);
        let has_initializer = matches!(self.record_of(declaration).as_parameter(), Some(data) if data.initializer.is_some());
        let remove_undefined = strict_null_checks
            && self.kind_of(declaration) == SyntaxKind::Parameter
            && has_initializer
            && self.has_type_facts(declared_type, tsc_types::TypeFacts::IS_UNDEFINED)?
            && !self.parameter_initializer_contains_undefined(declaration)?;
        if remove_undefined {
            self.get_type_with_facts(declared_type, tsc_types::TypeFacts::NE_UNDEFINED)
        } else {
            Ok(declared_type)
        }
    }

    /// tsc-port: parameterInitializerContainsUndefined @6.0.3
    /// tsc-hash: 63964a337ce0197adec292e2db7bdd00b0ce4cdf7033fb39ddecc833bd35cb35
    /// tsc-span: _tsc.js:71602-71617
    ///
    /// tsc cannot fail mid-resolution; ours can unwind
    /// (checkDeclarationInitializer), so the pushed resolution entry
    /// pops on the Err path too (the unwind invariant).
    fn parameter_initializer_contains_undefined(
        &mut self,
        declaration: NodeId,
    ) -> CheckResult<bool> {
        if let Some(cached) = *self
            .links
            .node_cold()
            .parameter_initializer_contains_undefined
            .get(declaration)
        {
            return Ok(cached);
        }
        if !self.push_type_resolution(
            crate::state::ResolutionTarget::Node(declaration),
            tsc_types::TypeSystemPropertyName::PARAMETER_INITIALIZER_CONTAINS_UNDEFINED,
        ) {
            let symbol = self.get_symbol_of_declaration(declaration)?;
            self.report_circularity_error(symbol);
            return Ok(true);
        }
        let initializer_type =
            match self.check_declaration_initializer(declaration, CheckMode::NORMAL, None) {
                Ok(ty) => ty,
                Err(unwind) => {
                    self.pop_type_resolution();
                    return Err(unwind);
                }
            };
        let contains =
            match self.has_type_facts(initializer_type, tsc_types::TypeFacts::IS_UNDEFINED) {
                Ok(contains) => contains,
                Err(unwind) => {
                    self.pop_type_resolution();
                    return Err(unwind);
                }
            };
        if !self.pop_type_resolution() {
            let symbol = self.get_symbol_of_declaration(declaration)?;
            self.report_circularity_error(symbol);
            return Ok(true);
        }
        if self
            .links
            .node_cold()
            .parameter_initializer_contains_undefined
            .get(declaration)
            .is_none()
        {
            self.links
                .set_node_parameter_initializer_contains_undefined(declaration, contains);
        }
        Ok(contains)
    }

    // ---- isMatchingReference — narrowing's identity gate ----
}

/// The DESTRUCTURING FLOW ENTRY (6.4b): tsc resolves the type of a
/// destructured element by flow-querying a parse-node-factory
/// synthetic access chain `base["p0"]…` carrying the base access's
/// flowNode. The checker cannot allocate nodes, so the chain is query
/// DATA (`FlowQuery::synthetic_props`) and every reference-shaped
/// probe of the walk goes through the `*_query_reference` wrappers
/// below.
impl<'a> CheckerState<'a> {
    /// tsc-port: getFlowTypeOfDestructuring @6.0.3
    /// tsc-hash: 59207005b9e8dbd8b079ce8e0f0701387c7c0c46c2a46dbe860407759dea31ac
    /// tsc-span: _tsc.js:55892-55895
    ///
    /// Live since 6.4b (the [FLOW M5] identity stub retired with the
    /// narrowers): no synthesizable reference means the declared type,
    /// exactly tsc's fallback.
    pub(crate) fn get_flow_type_of_destructuring(
        &mut self,
        node: NodeId,
        declared_type: TypeId,
    ) -> CheckResult<TypeId> {
        let Some((base, props)) = self.synthetic_element_access_chain(node)? else {
            return Ok(declared_type);
        };
        let flow_node = self.flow_node_of(base);
        let flow_file = self.binder.file_index_of_node(base);
        self.get_flow_type_of_reference_full(
            base,
            Some(props),
            /*synthetic_this_root*/ false,
            declared_type,
            declared_type,
            None,
            flow_node,
            flow_file,
        )
    }

    /// tsc-port: isAutoTypedProperty @6.0.3
    /// tsc-hash: 22db9875719e620527523222c51e406689b52a01cfb000d3bedd024fc203e521
    /// tsc-span: _tsc.js:56159-56162
    ///
    pub(crate) fn is_auto_typed_property(&self, symbol: SymbolId) -> bool {
        let Some(declaration) = self.binder.symbol(symbol).value_declaration else {
            return false;
        };
        let Some(data) = self.record_of(declaration).as_property_declaration() else {
            return false;
        };
        self.effective_type_annotation_node(declaration).is_none()
            && data.initializer.is_none()
            && (self
                .options
                .strict_option_value(self.options.no_implicit_any)
                || self.is_in_js_file(declaration))
    }

    /// The initialType of getFlowTypeOfProperty (56223): the
    /// base-class property type for non-auto (or ambient) properties,
    /// else undefined.
    /// tsrs-native: shared head of the property-flow entries below.
    fn flow_property_initial_type(&mut self, prop: Option<SymbolId>) -> CheckResult<TypeId> {
        let base_type = match prop {
            Some(prop) if self.binder.symbol(prop).value_declaration.is_some() => {
                let declaration = self
                    .binder
                    .symbol(prop)
                    .value_declaration
                    .expect("guarded above");
                let source = self.binder.source_of_node(declaration);
                let ambient = node_util::get_combined_modifier_flags(source, declaration)
                    .intersects(tsc_types::ModifierFlags::AMBIENT);
                if !self.is_auto_typed_property(prop) || ambient {
                    self.get_type_of_property_in_base_class(prop)?
                } else {
                    None
                }
            }
            _ => None,
        };
        Ok(base_type.unwrap_or(self.tables.intrinsics.undefined))
    }

    /// tsc-port: getFlowTypeOfProperty @6.0.3
    /// tsc-hash: 7aed7004de50963786cab68bc28c7de0bd4609c1d50760585af7700f1b5468cd
    /// tsc-span: _tsc.js:56222-56225
    ///
    /// The REAL-reference face (getFlowTypeOfAccessExpression's
    /// autoType route, 75347-75349): the reference is the source
    /// `this.x`-style access node itself.
    pub(crate) fn get_flow_type_of_property(
        &mut self,
        reference: NodeId,
        prop: Option<SymbolId>,
    ) -> CheckResult<TypeId> {
        let initial_type = self.flow_property_initial_type(prop)?;
        let auto = self.tables.intrinsics.auto;
        self.get_flow_type_of_reference(reference, auto, initial_type, None)
    }

    /// tsc symbolToString for the 7008 member argument
    /// (56202/56218): the declaration NAME text
    /// (declarationNameToString — a private prints `#p`, a
    /// string-literal name keeps its quotes), never the internal
    /// `__#<id>@` mangling. Nameless declarations fall back to the
    /// unescaped symbol name.
    fn member_implicit_any_display_name(&mut self, symbol: SymbolId) -> CheckResult<JsString> {
        if let Some(declaration) = self.binder.symbol(symbol).value_declaration {
            let source = self.binder.source_of_node(declaration);
            if let Some(name) = tsc_binder::node_util::get_name_of_declaration(source, declaration)
            {
                return self.text_of_node(name).map(JsString::from);
            }
        }
        Ok(self.symbol_display_name(symbol))
    }

    /// tsc-port: getFlowTypeInConstructor @6.0.3
    /// tsc-hash: 8ee01cd6a2c9aa0be7be68d5dd98b57a2fa868037c18f53dd837ac617b8089d4
    /// tsc-span: _tsc.js:56210-56221
    ///
    /// tsc builds a factory `this.<accessName>` reference parented to
    /// the constructor with flowNode = constructor.returnFlowNode —
    /// here the this-rooted synthetic chain + the binder's
    /// node_return_flow. The noImplicitAny auto/autoArray report and
    /// the all-nullable → None fallthrough mirror 56216-56220.
    pub(crate) fn get_flow_type_in_constructor(
        &mut self,
        symbol: SymbolId,
        constructor: NodeId,
    ) -> CheckResult<Option<TypeId>> {
        let flow_type = self.get_flow_type_of_property_synthetic(symbol, constructor)?;
        if self
            .options
            .strict_option_value(self.options.no_implicit_any)
            && (flow_type == self.tables.intrinsics.auto || self.is_auto_array_type(flow_type))
        {
            let display = self.member_implicit_any_display_name(symbol)?;
            let type_display = self.type_to_string(flow_type)?;
            let error_node = self.binder.symbol(symbol).value_declaration;
            self.error_at_js(
                error_node,
                &diagnostics::Member_0_implicitly_has_an_1_type,
                &[display.as_js(), (&type_display).into()],
            );
        }
        if self.every_type_is_nullable(flow_type)? {
            return Ok(None);
        }
        Ok(Some(self.convert_auto_to_any(flow_type)?))
    }

    /// tsc-port: getFlowTypeInStaticBlocks @6.0.3
    /// tsc-hash: 8267304a8dff577f7578e77f4fe511a192e9c50efb4358126bf52a5c9292bb52
    /// tsc-span: _tsc.js:56193-56209
    ///
    /// One synthetic query per static block (flowNode = the block's
    /// returnFlowNode); an all-nullable answer falls through to the
    /// NEXT block, exactly tsc's `continue`.
    pub(crate) fn get_flow_type_in_static_blocks(
        &mut self,
        symbol: SymbolId,
        static_blocks: &[NodeId],
    ) -> CheckResult<Option<TypeId>> {
        for &static_block in static_blocks {
            let flow_type = self.get_flow_type_of_property_synthetic(symbol, static_block)?;
            if self
                .options
                .strict_option_value(self.options.no_implicit_any)
                && (flow_type == self.tables.intrinsics.auto || self.is_auto_array_type(flow_type))
            {
                let display = self.member_implicit_any_display_name(symbol)?;
                let type_display = self.type_to_string(flow_type)?;
                let error_node = self.binder.symbol(symbol).value_declaration;
                self.error_at_js(
                    error_node,
                    &diagnostics::Member_0_implicitly_has_an_1_type,
                    &[display.as_js(), (&type_display).into()],
                );
            }
            if self.every_type_is_nullable(flow_type)? {
                continue;
            }
            return Ok(Some(self.convert_auto_to_any(flow_type)?));
        }
        Ok(None)
    }

    /// The everyType(flowType, isNullableType) composition
    /// (56201/56220) — the union traversal with a fallible predicate,
    /// the every_type_is_tuple_like idiom.
    /// tsrs-native: fallible-everyType instance.
    fn every_type_is_nullable(&mut self, ty: TypeId) -> CheckResult<bool> {
        let members: Vec<TypeId> = if self.tables.flags_of(ty).intersects(TypeFlags::UNION) {
            match &self.tables.type_of(ty).data {
                TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
                _ => unreachable!("union flag implies union data"),
            }
        } else {
            vec![ty]
        };
        for member in members {
            if !self.is_nullable_type(member)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The factory-`this.prop` query shared by the constructor and
    /// static-block entries (56195-56199/56212-56215): accessName =
    /// the private description after tsc's `__#…@` mangling, else the
    /// symbol's escaped name (the factory's unescape→escape round
    /// trip); flowNode = the container's returnFlowNode; the
    /// container doubles as tsc's `getControlFlowContainer` result
    /// for the factory reference (setParent(reference, container)).
    /// tsrs-native: this-rooted synthetic entry over the same spans.
    fn get_flow_type_of_property_synthetic(
        &mut self,
        symbol: SymbolId,
        container: NodeId,
    ) -> CheckResult<TypeId> {
        let escaped_name = self.binder.symbol(symbol).escaped_name;
        let description = escaped_name
            .as_js()
            .strip_prefix("__#")
            .and_then(|rest| rest.split_once("@"))
            .map(|(_, description)| description.to_owned());
        let access_name = description.map_or(escaped_name, EscapedName::from_escaped_value);
        let initial_type = self.flow_property_initial_type(Some(symbol))?;
        let auto = self.tables.intrinsics.auto;
        let file = self.binder.file_index_of_node(container);
        let flow_node = self
            .binder
            .file(file)
            .node_return_flow
            .get(&container)
            .copied();
        self.get_flow_type_of_reference_full(
            container,
            Some(vec![access_name]),
            /*synthetic_this_root*/ true,
            auto,
            initial_type,
            Some(container),
            flow_node,
            file,
        )
    }

    /// tsc-port: isPropertyInitializedInConstructor @6.0.3
    /// tsc-hash: edaabb7aee7ea30fa93514e56c90059b342cbba630ab8a075cf426af25b80444
    /// tsc-span: _tsc.js:85517-85525
    ///
    /// The 2564/2612 constructor probe: tsc fabricates a
    /// `this.<prop>` reference parented to the CONSTRUCTOR with
    /// flowNode = constructor.returnFlowNode and asks whether
    /// undefined survived the body's assignments. The declared type
    /// is the CALLER's second argument verbatim —
    /// checkPropertyInitialization passes the property type (85491),
    /// the 2612 face passes the DERIVED CLASS type (85370, a tsc
    /// quirk preserved as-is). Computed names ride the same chain:
    /// the element-access factory form (85518) reads back through
    /// getAccessedPropertyName as the symbol's late-bound name, which
    /// is what the synthetic chain matches on.
    pub(crate) fn is_property_initialized_in_constructor(
        &mut self,
        symbol: SymbolId,
        prop_type: TypeId,
        constructor: NodeId,
    ) -> CheckResult<bool> {
        let flow_type = self.property_initialization_flow_type(symbol, prop_type, constructor)?;
        Ok(!self.contains_undefined_type(flow_type))
    }

    /// tsc-port: isPropertyInitializedInStaticBlocks @6.0.3
    /// tsc-hash: 391d2cdaf50aeca1fbbfca25191e370ea5e2651803cc5fac9ac8a3ba75dea4fa
    /// tsc-span: _tsc.js:85502-85516
    ///
    /// One probe per static block (flowNode = the block's
    /// returnFlowNode); the caller supplies the pos-range-filtered
    /// block list (48036 passes `declaration.parent.pos ..
    /// current.pos`). Any block that proves undefined gone answers
    /// true.
    pub(crate) fn is_property_initialized_in_static_blocks(
        &mut self,
        symbol: SymbolId,
        prop_type: TypeId,
        static_blocks: &[NodeId],
    ) -> CheckResult<bool> {
        for &static_block in static_blocks {
            let flow_type =
                self.property_initialization_flow_type(symbol, prop_type, static_block)?;
            if !self.contains_undefined_type(flow_type) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The factory-`this.prop` query shared by the two
    /// property-initialization probes (85506-85511/85518-85523):
    /// the same this-rooted synthetic chain as
    /// get_flow_type_of_property_synthetic, but with the caller's
    /// declared type + getOptionalType initial, and NO flowContainer
    /// — tsc's getFlowTypeOfReference call omits it (the "-1" cache
    /// key slot), unlike the 5619x family.
    /// tsrs-native: this-rooted synthetic entry over the same spans.
    fn property_initialization_flow_type(
        &mut self,
        symbol: SymbolId,
        prop_type: TypeId,
        container: NodeId,
    ) -> CheckResult<TypeId> {
        let escaped_name = self.binder.symbol(symbol).escaped_name;
        let description = escaped_name
            .as_js()
            .strip_prefix("__#")
            .and_then(|rest| rest.split_once("@"))
            .map(|(_, description)| description.to_owned());
        let access_name = description.map_or(escaped_name, EscapedName::from_escaped_value);
        let initial_type = self.get_optional_type(prop_type, false)?;
        let file = self.binder.file_index_of_node(container);
        let flow_node = self
            .binder
            .file(file)
            .node_return_flow
            .get(&container)
            .copied();
        self.get_flow_type_of_reference_full(
            container,
            Some(vec![access_name]),
            /*synthetic_this_root*/ true,
            prop_type,
            initial_type,
            None,
            flow_node,
            file,
        )
    }

    /// tsc-port: getSyntheticElementAccess @6.0.3
    /// tsc-hash: 91b4a90678ee5656dc24899f0ca95842e3a91a02fd98e8af1fee89db006bb8d0
    /// tsc-span: _tsc.js:55896-55913
    ///
    /// Returns the chain encoding of tsc's synthetic node: the real
    /// BASE expression plus the accessed-name path (outermost last,
    /// escaped — the factory's string literal reads back through
    /// getAccessedPropertyName as an escaped name). tsc gates on the
    /// parent access carrying a flowNode; nested synthetic parents
    /// inherit the base's, so the chain gate is flow_node_of(base) —
    /// checked per level here (a REAL parent access without a flow
    /// node bails exactly like tsc's canHaveFlowNode miss).
    fn synthetic_element_access_chain(
        &mut self,
        node: NodeId,
    ) -> CheckResult<Option<(NodeId, Vec<EscapedName>)>> {
        let Some((base, mut props)) = self.parent_element_access_chain(node)? else {
            return Ok(None);
        };
        if self.flow_node_of(base).is_none() {
            return Ok(None);
        }
        let Some(prop_name) = self.get_destructuring_property_name(node)? else {
            return Ok(None);
        };
        // tsc 55901 `if (propName)`: the EMPTY text (`const {"": x}`)
        // is falsy — no synthetic access, declared type.
        if prop_name.is_empty() {
            return Ok(None);
        }
        props.push(EscapedName::escape(prop_name.as_js()));
        Ok(Some((base, props)))
    }

    /// tsc-port: getParentElementAccess @6.0.3
    /// tsc-hash: abde7d7ff460d0e6b275661e9a4ab27f2aeed2c63fbf60b56b4ba926e66e4b30
    /// tsc-span: _tsc.js:55914-55927
    ///
    /// The parent-access chain of a destructuring element: nested
    /// binding elements / property assignments recurse (another
    /// synthetic level), an enclosing array literal recurses on the
    /// literal itself, and the roots are the declaration initializer
    /// or the assignment RHS (real nodes, empty chain).
    fn parent_element_access_chain(
        &mut self,
        node: NodeId,
    ) -> CheckResult<Option<(NodeId, Vec<EscapedName>)>> {
        let Some(parent) = self.parent_of(node) else {
            return Ok(None);
        };
        let Some(ancestor) = self.parent_of(parent) else {
            return Ok(None);
        };
        match self.kind_of(ancestor) {
            SyntaxKind::BindingElement | SyntaxKind::PropertyAssignment => {
                self.synthetic_element_access_chain(ancestor)
            }
            SyntaxKind::ArrayLiteralExpression => self.synthetic_element_access_chain(parent),
            SyntaxKind::VariableDeclaration => {
                let initializer = match self.data_of(ancestor) {
                    NodeData::VariableDeclaration(data) => data.initializer,
                    _ => None,
                };
                Ok(initializer.map(|initializer| (initializer, Vec::new())))
            }
            SyntaxKind::BinaryExpression => {
                let right = match self.data_of(ancestor) {
                    NodeData::BinaryExpression(data) => data.right,
                    _ => None,
                };
                Ok(right.map(|right| (right, Vec::new())))
            }
            _ => Ok(None),
        }
    }

    /// tsc isMatchingReference with the QUERY's reference as source —
    /// the single entry every walk/narrower site uses, so a synthetic
    /// destructuring chain matches exactly like tsc's synthetic node.
    /// tsrs-native: dispatch over FlowQuery::synthetic_props.
    #[inline]
    pub(crate) fn is_matching_query_reference(
        &mut self,
        query: &FlowQuery,
        target: NodeId,
    ) -> CheckResult<bool> {
        // The root is decoded only where an identifier's symbol is read
        // ([`LinksTables::identifier_root_symbol`]).
        match (
            query.synthetic_props.as_deref(),
            query.identifier_root.is_some(),
        ) {
            (None, true) => match self.kind_of(target) {
                SyntaxKind::ParenthesizedExpression
                | SyntaxKind::NonNullExpression
                | SyntaxKind::BinaryExpression => {
                    self.is_matching_reference(query.reference, target)
                }
                kind => self.is_matching_identifier_reference(
                    query.reference,
                    target,
                    kind,
                    Some(query.identifier_root),
                ),
            },
            (None, false) => self.is_matching_reference(query.reference, target),
            (Some(props), _) => self.is_matching_synthetic_chain(
                query.reference,
                props,
                query.synthetic_this_root,
                target,
            ),
        }
    }

    /// tsc isMatchingReference (69448) with source = the synthetic
    /// chain `base[p0]…[pn]`: the target-side unwrap arms mirror the
    /// plain port; the source access arm compares the outermost chain
    /// name against the target's accessed name and recurses on the
    /// receivers (an empty chain IS the base — plain matching, or the
    /// ThisKeyword kind test when the chain is this-rooted).
    /// tsrs-native: chain-encoded source arm of the same tsc span.
    #[inline(never)]
    fn is_matching_synthetic_chain(
        &mut self,
        base: NodeId,
        props: &[EscapedName],
        this_root: bool,
        target: NodeId,
    ) -> CheckResult<bool> {
        let Some((outer, receiver_props)) = props.split_last() else {
            if this_root {
                return Ok(self.is_matching_this_target(target));
            }
            return self.is_matching_reference(base, target);
        };
        match self.kind_of(target) {
            SyntaxKind::ParenthesizedExpression | SyntaxKind::NonNullExpression => {
                let inner = match self.data_of(target) {
                    NodeData::ParenthesizedExpression(data) => data.expression,
                    NodeData::NonNullExpression(data) => data.expression,
                    _ => None,
                };
                match inner {
                    Some(inner) if !self.is_jsdoc_type_cast(inner) => {
                        self.is_matching_synthetic_chain(base, props, this_root, inner)
                    }
                    _ => Ok(false),
                }
            }
            SyntaxKind::BinaryExpression => {
                if let Some(data) = self.record_of(target).as_binary_expression() {
                    let (left, right, operator) = (data.left, data.right, data.operator_token);
                    if let (Some(left), Some(operator)) = (left, operator) {
                        if node_util::is_assignment_operator(self.kind_of(operator))
                            && self.is_matching_synthetic_chain(base, props, this_root, left)?
                        {
                            return Ok(true);
                        }
                    }
                    if let (Some(right), Some(operator)) = (right, operator) {
                        if self.kind_of(operator) == SyntaxKind::CommaToken
                            && self.is_matching_synthetic_chain(base, props, this_root, right)?
                        {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
                let Some(target_name) = self.get_accessed_property_name(target)? else {
                    return Ok(false);
                };
                if &target_name != outer {
                    return Ok(false);
                }
                let receiver = match self.data_of(target) {
                    NodeData::PropertyAccessExpression(data) => data.expression,
                    NodeData::ElementAccessExpression(data) => data.expression,
                    _ => None,
                };
                match receiver {
                    Some(receiver) => {
                        self.is_matching_synthetic_chain(base, receiver_props, this_root, receiver)
                    }
                    None => Ok(false),
                }
            }
            _ => Ok(false),
        }
    }

    /// tsc isMatchingReference's ThisKeyword source arm (69460) with
    /// the factory `this` as source: the TARGET-side unwrap arms
    /// (paren/nonnull/assignment-left/comma-right) still apply, then
    /// the arm is a plain kind test.
    /// tsrs-native: grounding of the this-rooted synthetic chain.
    fn is_matching_this_target(&self, target: NodeId) -> bool {
        match self.kind_of(target) {
            SyntaxKind::ParenthesizedExpression | SyntaxKind::NonNullExpression => {
                let inner = match self.data_of(target) {
                    NodeData::ParenthesizedExpression(data) => data.expression,
                    NodeData::NonNullExpression(data) => data.expression,
                    _ => None,
                };
                inner.is_some_and(|inner| {
                    !self.is_jsdoc_type_cast(inner) && self.is_matching_this_target(inner)
                })
            }
            SyntaxKind::BinaryExpression => {
                let Some(data) = self.record_of(target).as_binary_expression() else {
                    return false;
                };
                let (left, right, operator) = (data.left, data.right, data.operator_token);
                let Some(operator) = operator else {
                    return false;
                };
                if node_util::is_assignment_operator(self.kind_of(operator)) {
                    if let Some(left) = left {
                        if self.is_matching_this_target(left) {
                            return true;
                        }
                    }
                }
                if self.kind_of(operator) == SyntaxKind::CommaToken {
                    if let Some(right) = right {
                        return self.is_matching_this_target(right);
                    }
                }
                false
            }
            SyntaxKind::ThisKeyword => true,
            _ => false,
        }
    }

    /// The source-oriented twin (a REAL source node against the
    /// factory `this` target): isMatchingReference's source-side
    /// paren/nonnull unwrap, then the ThisKeyword kind test.
    /// tsrs-native: grounding of real_node_matches_synthetic_chain
    /// for this-rooted chains.
    fn is_this_reference_source(&self, source: NodeId) -> bool {
        match self.kind_of(source) {
            SyntaxKind::ParenthesizedExpression | SyntaxKind::NonNullExpression => {
                let inner = match self.data_of(source) {
                    NodeData::ParenthesizedExpression(data) => data.expression,
                    NodeData::NonNullExpression(data) => data.expression,
                    _ => None,
                };
                inner.is_some_and(|inner| {
                    !self.is_jsdoc_type_cast(inner) && self.is_this_reference_source(inner)
                })
            }
            SyntaxKind::ThisKeyword => true,
            _ => false,
        }
    }

    /// tsc containsMatchingReference with the QUERY's reference as
    /// source: the synthetic chain strips one level at a time (each
    /// prefix is "contained"), then continues into the real base.
    /// tsrs-native: dispatch over FlowQuery::synthetic_props.
    #[inline]
    pub(crate) fn contains_matching_query_reference(
        &mut self,
        query: &FlowQuery,
        target: NodeId,
    ) -> CheckResult<bool> {
        if let Some(props) = query.synthetic_props.as_deref() {
            return self.synthetic_chain_contains_reference(query, props, target);
        }
        if query.has_identifier_root() {
            debug_assert_eq!(self.kind_of(query.reference), SyntaxKind::Identifier);
            return Ok(false);
        }
        self.contains_matching_reference(query.reference, target)
    }

    #[inline(never)]
    fn synthetic_chain_contains_reference(
        &mut self,
        query: &FlowQuery,
        props: &[EscapedName],
        target: NodeId,
    ) -> CheckResult<bool> {
        for len in (1..props.len()).rev() {
            if self.is_matching_synthetic_chain(
                query.reference,
                &props[..len],
                query.synthetic_this_root,
                target,
            )? {
                return Ok(true);
            }
        }
        if query.synthetic_this_root {
            // The stripped root IS the factory `this`; a bare `this`
            // is not an access, so tsc's receiver loop ends here.
            return Ok(self.is_matching_this_target(target));
        }
        if self.is_matching_reference(query.reference, target)? {
            return Ok(true);
        }
        self.contains_matching_reference(query.reference, target)
    }

    /// tsc getAccessedPropertyName(reference), synthetic-aware: the
    /// chain's outermost name IS the accessed name of tsc's factory
    /// node.
    /// tsrs-native: dispatch over FlowQuery::synthetic_props.
    pub(crate) fn query_reference_accessed_property_name(
        &mut self,
        query: &FlowQuery,
    ) -> CheckResult<Option<EscapedName>> {
        match &query.synthetic_props {
            Some(props) => Ok(props.last().cloned()),
            None => self.get_accessed_property_name(query.reference),
        }
    }

    /// tsc isAccessExpression(reference), synthetic-aware (the
    /// factory node is an ElementAccessExpression).
    /// tsrs-native: dispatch over FlowQuery::synthetic_props.
    pub(crate) fn query_reference_is_access(&self, query: &FlowQuery) -> bool {
        match &query.synthetic_props {
            Some(props) => !props.is_empty(),
            None => matches!(
                self.kind_of(query.reference),
                SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression
            ),
        }
    }

    /// tsc isMatchingReference(reference.expression, target) for an
    /// access-shaped reference, synthetic-aware (the chain minus its
    /// outermost name is the receiver).
    /// tsrs-native: dispatch over FlowQuery::synthetic_props.
    pub(crate) fn query_reference_receiver_matches(
        &mut self,
        query: &FlowQuery,
        target: NodeId,
    ) -> CheckResult<bool> {
        match query.synthetic_props.as_deref() {
            Some(props) => {
                let receiver = &props[..props.len().saturating_sub(1)];
                self.is_matching_synthetic_chain(
                    query.reference,
                    receiver,
                    query.synthetic_this_root,
                    target,
                )
            }
            None => match self.access_expression_of(query.reference) {
                Some(receiver) => self.is_matching_reference(receiver, target),
                None => Ok(false),
            },
        }
    }

    /// tsc optionalChainContainsReference(expr, reference): UNLIKE
    /// every other narrowing site, the reference is isMatching-
    /// Reference's TARGET here (69557 walks the chain on the source
    /// side) — so the synthetic arm uses the target-oriented matcher
    /// (no assignment/comma unwrap on the real chain parts; those
    /// arms are target-side only). Plain queries keep the vetted node
    /// helper.
    /// tsrs-native: dispatch over FlowQuery::synthetic_props.
    pub(crate) fn optional_chain_contains_query_reference(
        &mut self,
        source: NodeId,
        query: &FlowQuery,
    ) -> CheckResult<bool> {
        match query.synthetic_props.as_deref() {
            Some(props) => self.optional_chain_contains_synthetic_reference(source, query, props),
            None => self.optional_chain_contains_reference(source, query.reference),
        }
    }

    #[inline(never)]
    fn optional_chain_contains_synthetic_reference(
        &mut self,
        mut source: NodeId,
        query: &FlowQuery,
        props: &[EscapedName],
    ) -> CheckResult<bool> {
        loop {
            if !node_util::is_optional_chain(&Published, source) {
                return Ok(false);
            }
            let next = match self.data_of(source) {
                NodeData::PropertyAccessExpression(data) => data.expression,
                NodeData::ElementAccessExpression(data) => data.expression,
                NodeData::CallExpression(data) => data.expression,
                NodeData::NonNullExpression(data) => data.expression,
                _ => None,
            };
            let Some(next) = next else {
                return Ok(false);
            };
            source = next;
            if self.real_node_matches_synthetic_chain(
                source,
                query.reference,
                props,
                query.synthetic_this_root,
            )? {
                return Ok(true);
            }
        }
    }

    /// tsc isMatchingReference (69448) with source = a REAL node and
    /// target = the synthetic chain: the target-side unwrap arms
    /// (paren/nonnull/assignment/comma) are no-ops on the factory
    /// access, so only the source-side arms run — paren/nonnull
    /// unwrapping and the access name-and-receiver recursion. The
    /// identifier/this/super source arms compare against an access-
    /// shaped target and are false while chain names remain.
    /// tsrs-native: target-oriented arm of the same tsc span.
    fn real_node_matches_synthetic_chain(
        &mut self,
        source: NodeId,
        base: NodeId,
        props: &[EscapedName],
        this_root: bool,
    ) -> CheckResult<bool> {
        let Some((outer, receiver_props)) = props.split_last() else {
            if this_root {
                return Ok(self.is_this_reference_source(source));
            }
            return self.is_matching_reference(source, base);
        };
        match self.kind_of(source) {
            SyntaxKind::ParenthesizedExpression | SyntaxKind::NonNullExpression => {
                let inner = match self.data_of(source) {
                    NodeData::ParenthesizedExpression(data) => data.expression,
                    NodeData::NonNullExpression(data) => data.expression,
                    _ => None,
                };
                match inner {
                    Some(inner) if !self.is_jsdoc_type_cast(inner) => {
                        self.real_node_matches_synthetic_chain(inner, base, props, this_root)
                    }
                    _ => Ok(false),
                }
            }
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
                let Some(source_name) = self.get_accessed_property_name(source)? else {
                    return Ok(false);
                };
                if &source_name != outer {
                    return Ok(false);
                }
                let receiver = match self.data_of(source) {
                    NodeData::PropertyAccessExpression(data) => data.expression,
                    NodeData::ElementAccessExpression(data) => data.expression,
                    _ => None,
                };
                match receiver {
                    Some(receiver) => self.real_node_matches_synthetic_chain(
                        receiver,
                        base,
                        receiver_props,
                        this_root,
                    ),
                    None => Ok(false),
                }
            }
            _ => Ok(false),
        }
    }
}

/// The 6.1 PRELUDE UNIT (m5-flow-steps.md: isMatchingReference +
/// getAccessedPropertyName move up from the old 6.5 slot): ported
/// complete and DIRECT per checker-key §4.6, consumed from 6.2 on by
/// the assignment/array-mutation arms (the 6.4 narrowers join later).
impl<'a> CheckerState<'a> {
    /// tsc-port: isMatchingReference @6.0.3
    /// tsc-hash: bfcd27bb28aba7f547933de9d45ca18c2e2882c8be48e69afead82e127fca6b7
    /// tsc-span: _tsc.js:69448-69492
    ///
    /// Ported DIRECTLY (checker-key §4.6): symbol-resolved
    /// identifiers, property/element access by accessed-name +
    /// matching receiver (incl. the constant/unassigned-local index
    /// form), this/super/meta-property, comma and assignment
    /// unwrapping. Two unresolved identifiers compare EQUAL (tsc:
    /// unknownSymbol === unknownSymbol) — our get_resolved_symbol
    /// returns None for unknownSymbol, and None == None.
    pub(crate) fn is_matching_reference(
        &mut self,
        source: NodeId,
        target: NodeId,
    ) -> CheckResult<bool> {
        match self.kind_of(target) {
            SyntaxKind::ParenthesizedExpression | SyntaxKind::NonNullExpression => {
                let inner = self.record_of(target).expression_field();
                if let Some(inner) = inner {
                    if self.is_jsdoc_type_cast(inner) {
                        return Ok(false);
                    }
                    return self.is_matching_reference(source, inner);
                }
                return Ok(false);
            }
            SyntaxKind::BinaryExpression => {
                if let Some(data) = self.record_of(target).as_binary_expression() {
                    let (left, right, operator) = (data.left, data.right, data.operator_token);
                    if let (Some(left), Some(operator)) = (left, operator) {
                        if node_util::is_assignment_operator(self.kind_of(operator))
                            && self.is_matching_reference(source, left)?
                        {
                            return Ok(true);
                        }
                    }
                    if let (Some(right), Some(operator)) = (right, operator) {
                        if self.kind_of(operator) == SyntaxKind::CommaToken
                            && self.is_matching_reference(source, right)?
                        {
                            return Ok(true);
                        }
                    }
                }
                // tsc's target arm RETURNS here (69455): a binary
                // target that matches through neither its assignment
                // left nor its comma right matches nothing — the
                // source switch is not consulted.
                return Ok(false);
            }
            _ => {}
        }
        match self.kind_of(source) {
            SyntaxKind::ThisKeyword => Ok(self.kind_of(target) == SyntaxKind::ThisKeyword),
            SyntaxKind::SuperKeyword => Ok(self.kind_of(target) == SyntaxKind::SuperKeyword),
            source_kind @ (SyntaxKind::MetaProperty
            | SyntaxKind::Identifier
            | SyntaxKind::PrivateIdentifier
            | SyntaxKind::NonNullExpression
            | SyntaxKind::ParenthesizedExpression
            | SyntaxKind::SatisfiesExpression
            | SyntaxKind::PropertyAccessExpression
            | SyntaxKind::ElementAccessExpression
            | SyntaxKind::QualifiedName
            | SyntaxKind::BinaryExpression) => {
                self.is_matching_reference_worker(source, target, source_kind)
            }
            _ => Ok(false),
        }
    }

    /// Read a prepared source's current value, retaining ordinary resolution
    /// if an intervening late-bind unwind cleared its field.
    #[inline]
    fn get_matching_identifier_symbol(
        &mut self,
        source: NodeId,
        location: Option<IdentifierRoot>,
    ) -> CheckResult<Option<SymbolId>> {
        let cached = location.and_then(|root| self.links.identifier_root_symbol(source, root));
        if let Some(cached) = cached {
            // This is the cached branch of get_resolved_symbol. A vacant
            // field falls through to that getter, which counts its own read.
            tsc_types::perf::bump(tsc_types::perf::PerfCounter::LinksNodeReads);
            return Ok((cached != self.unknown_symbol).then_some(cached));
        }
        self.get_resolved_symbol(source)
    }

    /// The identifier body after its immutable source shape is known.
    /// Source and target symbol requests retain their original order.
    #[inline]
    fn is_matching_identifier_reference(
        &mut self,
        source: NodeId,
        target: NodeId,
        target_kind: SyntaxKind,
        location: Option<IdentifierRoot>,
    ) -> CheckResult<bool> {
        match target_kind {
            SyntaxKind::Identifier => {
                let source_symbol = self.get_matching_identifier_symbol(source, location)?;
                let target_symbol = self.get_resolved_symbol(target)?;
                Ok(source_symbol == target_symbol)
            }
            SyntaxKind::VariableDeclaration | SyntaxKind::BindingElement => {
                self.identifier_matches_declaration(source, target, location, None)
            }
            _ => Ok(false),
        }
    }

    #[inline]
    fn identifier_matches_declaration(
        &mut self,
        source: NodeId,
        target: NodeId,
        location: Option<IdentifierRoot>,
        published: Option<SymbolId>,
    ) -> CheckResult<bool> {
        let Some(source_symbol) = self.get_matching_identifier_symbol(source, location)? else {
            return Ok(false);
        };
        let exported = self.get_export_symbol_of_value_symbol_if_exported(source_symbol);
        debug_assert!(published.is_none() || published == self.node_symbol(target));
        Ok(published
            .or_else(|| self.node_symbol(target))
            .is_some_and(|target_symbol| exported == self.get_merged_symbol(target_symbol)))
    }

    /// Property/symbol work after the target-first normalization and the
    /// cheap terminal cases. Recursive probes re-enter the same matcher.
    #[inline(never)]
    fn is_matching_reference_worker(
        &mut self,
        source: NodeId,
        target: NodeId,
        source_kind: SyntaxKind,
    ) -> CheckResult<bool> {
        match source_kind {
            SyntaxKind::MetaProperty => {
                if self.kind_of(target) != SyntaxKind::MetaProperty {
                    return Ok(false);
                }
                // keywordToken equality: the arena stores no token
                // node; new.target vs import.meta is derivable
                // (meta_property_is_new).
                if self.meta_property_is_new(source) != self.meta_property_is_new(target) {
                    return Ok(false);
                }
                let (source_name, target_name) = (
                    self.record_of(source).name_field(),
                    self.record_of(target).name_field(),
                );
                Ok(self.escaped_text_of(source_name) == self.escaped_text_of(target_name))
            }
            SyntaxKind::Identifier | SyntaxKind::PrivateIdentifier => {
                if self.is_this_in_type_query(source) {
                    return Ok(self.kind_of(target) == SyntaxKind::ThisKeyword);
                }
                self.is_matching_identifier_reference(source, target, self.kind_of(target), None)
            }
            SyntaxKind::NonNullExpression
            | SyntaxKind::ParenthesizedExpression
            | SyntaxKind::SatisfiesExpression => {
                let inner = self.record_of(source).expression_field();
                match inner {
                    Some(inner) if !self.is_jsdoc_type_cast(inner) => {
                        self.is_matching_reference(inner, target)
                    }
                    _ => Ok(false),
                }
            }
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
                if let Some(source_property_name) = self.get_accessed_property_name(source)? {
                    let target_is_access = matches!(
                        self.kind_of(target),
                        SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression
                    );
                    let target_property_name = if target_is_access {
                        self.get_accessed_property_name(target)?
                    } else {
                        None
                    };
                    if let Some(target_property_name) = target_property_name {
                        if target_property_name != source_property_name {
                            return Ok(false);
                        }
                        let (Some(source_expression), Some(target_expression)) = (
                            self.access_expression_of(source),
                            self.access_expression_of(target),
                        ) else {
                            return Ok(false);
                        };
                        return self.is_matching_reference(source_expression, target_expression);
                    }
                }
                if self.kind_of(source) == SyntaxKind::ElementAccessExpression
                    && self.kind_of(target) == SyntaxKind::ElementAccessExpression
                {
                    let (source_argument, target_argument) = (
                        self.element_access_argument_of(source),
                        self.element_access_argument_of(target),
                    );
                    if let (Some(source_argument), Some(target_argument)) =
                        (source_argument, target_argument)
                    {
                        if self.kind_of(source_argument) == SyntaxKind::Identifier
                            && self.kind_of(target_argument) == SyntaxKind::Identifier
                        {
                            let source_symbol = self.get_resolved_symbol(source_argument)?;
                            let target_symbol = self.get_resolved_symbol(target_argument)?;
                            if let Some(symbol) =
                                source_symbol.filter(|_| source_symbol == target_symbol)
                            {
                                if self.is_constant_variable(symbol)
                                    || (self.is_parameter_or_mutable_local_variable(symbol)
                                        && !self.is_symbol_assigned(symbol)?)
                                {
                                    let (Some(source_expression), Some(target_expression)) = (
                                        self.access_expression_of(source),
                                        self.access_expression_of(target),
                                    ) else {
                                        return Ok(false);
                                    };
                                    return self.is_matching_reference(
                                        source_expression,
                                        target_expression,
                                    );
                                }
                            }
                        }
                    }
                }
                Ok(false)
            }
            SyntaxKind::QualifiedName => {
                if !matches!(
                    self.kind_of(target),
                    SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression
                ) {
                    return Ok(false);
                }
                let Some(data) = self.record_of(source).as_qualified_name() else {
                    return Ok(false);
                };
                let (left, right) = (data.left, data.right);
                let (Some(left), Some(right)) = (left, right) else {
                    return Ok(false);
                };
                let right_text = self
                    .escaped_text_of(Some(right))
                    .map(tsc_types::EscapedName::from_identifier_escaped_text);
                let accessed = self.get_accessed_property_name(target)?;
                if right_text.is_none() || right_text != accessed {
                    return Ok(false);
                }
                let Some(target_expression) = self.access_expression_of(target) else {
                    return Ok(false);
                };
                self.is_matching_reference(left, target_expression)
            }
            SyntaxKind::BinaryExpression => {
                let Some(data) = self.record_of(source).as_binary_expression() else {
                    return Ok(false);
                };
                let (right, operator) = (data.right, data.operator_token);
                let (Some(right), Some(operator)) = (right, operator) else {
                    return Ok(false);
                };
                if self.kind_of(operator) != SyntaxKind::CommaToken {
                    return Ok(false);
                }
                self.is_matching_reference(right, target)
            }
            _ => Ok(false),
        }
    }

    /// tsc node.symbol without the merged hop (getSymbolOfDeclaration).
    /// tsrs-native: binder node_symbol read behind the declaration
    /// merge (isMatchingReference compares against the export-mapped
    /// merged symbol, so the declaration side merges too).
    pub(crate) fn get_symbol_of_declaration_opt(&self, declaration: NodeId) -> Option<SymbolId> {
        self.binder
            .node_symbol(declaration)
            .map(|symbol| self.get_merged_symbol(symbol))
    }

    /// The `.expression` receiver of an access expression.
    fn access_expression_of(&self, node: NodeId) -> Option<NodeId> {
        let record = self.record_of(node);
        match record.kind {
            SyntaxKind::PropertyAccessExpression | SyntaxKind::ElementAccessExpression => {
                record.expression_field()
            }
            _ => None,
        }
    }

    /// The `.argumentExpression` of an element access.
    /// tsrs-native: NodeData accessor.
    fn element_access_argument_of(&self, node: NodeId) -> Option<NodeId> {
        match self.record_of(node).as_element_access_expression() {
            Some(data) => data.argument_expression,
            _ => None,
        }
    }

    /// The escaped text of an identifier-like name node.
    /// tsrs-native: NodeData accessor.
    pub(crate) fn escaped_text_of(&self, node: Option<NodeId>) -> Option<&'a str> {
        let node = node?;
        match_record! { self.record_of(node), {
            as_identifier(data) => Some(data.escaped_text.identifier_text()),
            as_private_identifier(data) => Some(data.escaped_text.identifier_text()),
            _ => None,
        }}
    }

    /// tsc-port: getAccessedPropertyName @6.0.3
    /// tsc-hash: 775e4e1ff558a01ca3e9378a6db2bd6b7a93ff278365c4389443aaacb27dd0b6
    /// tsc-span: _tsc.js:69493-69508
    pub(crate) fn get_accessed_property_name(
        &mut self,
        access: NodeId,
    ) -> CheckResult<Option<EscapedName>> {
        match self.kind_of(access) {
            SyntaxKind::PropertyAccessExpression => {
                let Some(data) = self.record_of(access).as_property_access_expression() else {
                    return Ok(None);
                };
                Ok(data.name.and_then(|name| self.identifier_name_of(name)))
            }
            SyntaxKind::ElementAccessExpression => {
                self.try_get_element_access_expression_name(access)
            }
            SyntaxKind::BindingElement => {
                let name = self.get_destructuring_property_name(access)?;
                Ok(name.map(|name| EscapedName::escape(name.as_js())))
            }
            SyntaxKind::Parameter => {
                let Some(parent) = self.parent_of(access) else {
                    return Ok(None);
                };
                let parameters = match self.data_of(parent) {
                    NodeData::FunctionDeclaration(data) => data.parameters,
                    NodeData::FunctionExpression(data) => data.parameters,
                    NodeData::ArrowFunction(data) => data.parameters,
                    NodeData::MethodDeclaration(data) => data.parameters,
                    NodeData::Constructor(data) => data.parameters,
                    NodeData::GetAccessor(data) => data.parameters,
                    NodeData::SetAccessor(data) => data.parameters,
                    _ => None,
                };
                let Some(parameters) = parameters else {
                    return Ok(None);
                };
                let index = self
                    .binder
                    .node_array(parameters)
                    .nodes
                    .iter()
                    .position(|&parameter| parameter == access);
                Ok(index.map(|index| EscapedName::from_escaped_value(index.to_string().into())))
            }
            _ => Ok(None),
        }
    }

    /// tsc-port: tryGetNameFromType @6.0.3
    /// tsc-hash: 7a5ee7d20b95577c6e5e15f5c17f14c80d0ed861a6e6f060938a60e33cd9f671
    /// tsc-span: _tsc.js:69509-69511
    pub(crate) fn try_get_name_from_type(&self, ty: TypeId) -> Option<EscapedName> {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(TypeFlags::UNIQUE_ES_SYMBOL) {
            if let TypeData::UniqueESSymbol { escaped_name } = &self.tables.type_of(ty).data {
                return Some(*escaped_name);
            }
            return None;
        }
        if flags.intersects(TypeFlags::STRING_OR_NUMBER_LITERAL) {
            // tsc: escapeLeadingUnderscores("" + type.value).
            if let Some(value) = self.tables.literal_value(ty) {
                return match value {
                    tsc_types::LiteralValue::String(text) => Some(EscapedName::escape(text)),
                    tsc_types::LiteralValue::Number(number) => Some(EscapedName::escape(
                        tsc_types::js_number_to_string(number).as_str().into(),
                    )),
                    tsc_types::LiteralValue::BigInt(_) => None,
                };
            }
            return None;
        }
        None
    }

    /// tsc-port: tryGetElementAccessExpressionName @6.0.3
    /// tsc-hash: 1daecf8e70c80e9850c15614e61823ff533f6bacc75f4bfb00b352888f68c60a
    /// tsc-span: _tsc.js:69512-69514
    pub(crate) fn try_get_element_access_expression_name(
        &mut self,
        node: NodeId,
    ) -> CheckResult<Option<EscapedName>> {
        let Some(argument) = self.element_access_argument_of(node) else {
            return Ok(None);
        };
        if node_util::is_string_or_numeric_literal_like(&Published, argument) {
            let text = match_record! { self.record_of(argument), {
                as_string_literal(data) => self.text_js(data.text).to_owned(),
                as_numeric_literal(data) => {
                    tsc_types::JsString::from(self.text_utf8(data.text))
                },
                as_no_substitution_template_literal(data) => self.text_js(data.text).to_owned(),
                _ => return Ok(None),
            }};
            return Ok(Some(EscapedName::escape(text.as_js())));
        }
        if node_util::is_entity_name_expression(&Published, argument) {
            return self.try_get_name_from_entity_name_expression(argument);
        }
        Ok(None)
    }

    /// tsc-port: tryGetNameFromEntityNameExpression @6.0.3
    /// tsc-hash: 5f35d70153b842f929c2e08c60f78b22d0ac56fff1a2d6be86b4844e0db96b88
    /// tsc-span: _tsc.js:69515-69543
    fn try_get_name_from_entity_name_expression(
        &mut self,
        node: NodeId,
    ) -> CheckResult<Option<EscapedName>> {
        let Some(symbol) =
            self.resolve_entity_name(node, SymbolFlags::VALUE, /*ignore_errors*/ true, None)?
        else {
            return Ok(None);
        };
        let is_enum_member = self
            .binder
            .symbol(symbol)
            .flags
            .intersects(SymbolFlags::ENUM_MEMBER);
        if !(self.is_constant_variable(symbol) || is_enum_member) {
            return Ok(None);
        }
        let Some(declaration) = self.binder.symbol(symbol).value_declaration else {
            return Ok(None);
        };
        if let Some(type_node_type) = self.try_get_type_from_effective_type_node(declaration)? {
            if let Some(name) = self.try_get_name_from_type(type_node_type) {
                return Ok(Some(name));
            }
        }
        // tsgo (flow.go:1767-1770) leaves binding elements out: their
        // initializers do not alone decide their types, and resolving the
        // full types can be circular (TypeScript issue 63192).
        let has_only_expression_initializer = matches!(
            self.kind_of(declaration),
            SyntaxKind::VariableDeclaration
                | SyntaxKind::Parameter
                | SyntaxKind::PropertyDeclaration
                | SyntaxKind::PropertyAssignment
                | SyntaxKind::EnumMember
        );
        if has_only_expression_initializer
            && self.is_block_scoped_name_declared_before_use(declaration, node)?
        {
            let initializer = match_record! { self.record_of(declaration), {
                as_variable_declaration(data) => data.initializer,
                as_parameter(data) => data.initializer,
                as_property_declaration(data) => data.initializer,
                as_property_assignment(data) => data.initializer,
                as_enum_member(data) => data.initializer,
                _ => None,
            }};
            if let Some(initializer) = initializer {
                let initializer_type = self.get_type_of_expression(initializer)?;
                return Ok(self.try_get_name_from_type(initializer_type));
            }
            if self.kind_of(declaration) == SyntaxKind::EnumMember {
                let Some(data) = self.record_of(declaration).as_enum_member() else {
                    return Ok(None);
                };
                let Some(name) = data.name else {
                    return Ok(None);
                };
                return Ok(Some(self.get_text_of_property_name(name)?));
            }
        }
        Ok(None)
    }

    /// tsc-port: getDestructuringPropertyName @6.0.3
    /// tsc-hash: 1dbd2a17e292c118cde00841a6132ad158c447ad16ad6dc5e1a71ca8ec6ea2a0
    /// tsc-span: _tsc.js:55928-55937
    fn get_destructuring_property_name(&mut self, node: NodeId) -> CheckResult<Option<JsString>> {
        let Some(parent) = self.parent_of(node) else {
            return Ok(None);
        };
        if self.kind_of(node) == SyntaxKind::BindingElement
            && self.kind_of(parent) == SyntaxKind::ObjectBindingPattern
        {
            let Some(data) = self.record_of(node).as_binding_element() else {
                return Ok(None);
            };
            let Some(name) = data.property_name.or(data.name) else {
                return Ok(None);
            };
            return self.get_literal_property_name_text(name);
        }
        if matches!(
            self.kind_of(node),
            SyntaxKind::PropertyAssignment | SyntaxKind::ShorthandPropertyAssignment
        ) {
            let name = match self.data_of(node) {
                NodeData::PropertyAssignment(data) => data.name,
                NodeData::ShorthandPropertyAssignment(data) => data.name,
                _ => None,
            };
            let Some(name) = name else {
                return Ok(None);
            };
            return self.get_literal_property_name_text(name);
        }
        let elements = match self.data_of(parent) {
            NodeData::ArrayBindingPattern(data) => data.elements,
            NodeData::ObjectBindingPattern(data) => data.elements,
            // The assignment-destructuring form: an array-literal
            // element's name is its position (`parent.elements`
            // covers both pattern and literal parents in tsc; the
            // 6.4b getFlowTypeOfDestructuring un-stub is the first
            // caller to reach the literal shape).
            NodeData::ArrayLiteralExpression(data) => data.elements,
            _ => None,
        };
        let Some(elements) = elements else {
            return Ok(None);
        };
        let index = self
            .binder
            .node_array(elements)
            .nodes
            .iter()
            .position(|&element| element == node);
        Ok(index.map(|index| JsString::from(index.to_string())))
    }

    /// tsc-port: getLiteralPropertyNameText @6.0.3
    /// tsc-hash: ab1c220ebc53b052cfc7338dc7285089cb02d0be1612cc32eccff29941db8669
    /// tsc-span: _tsc.js:55938-55941
    fn get_literal_property_name_text(&mut self, name: NodeId) -> CheckResult<Option<JsString>> {
        let ty = self.get_literal_type_from_property_name(name)?;
        if !self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::STRING_OR_NUMBER_LITERAL)
        {
            return Ok(None);
        }
        if let Some(value) = self.tables.literal_value(ty) {
            return Ok(match value {
                tsc_types::LiteralValue::String(text) => Some(text.to_owned()),
                tsc_types::LiteralValue::Number(number) => {
                    Some(tsc_types::tables::js_number_to_string(number).into())
                }
                tsc_types::LiteralValue::BigInt(_) => None,
            });
        }
        Ok(None)
    }
}

impl<'a> CheckerState<'a> {
    // ---- the assignment-marking family ----

    /// tsc-port: isSymbolAssignedDefinitely @6.0.3
    /// tsc-hash: 8ef630d8e573b3afa896293dc2d82d43292a9ce5db97be59e2d8e25df20da7ec
    /// tsc-span: _tsc.js:71480-71485
    ///
    /// The second read after isSymbolAssigned is live in tsc: the
    /// marking pass may SET lastAssignmentPos as a side effect.
    pub(crate) fn is_symbol_assigned_definitely(&mut self, symbol: SymbolId) -> CheckResult<bool> {
        if let Some(pos) = self.links.symbol_cold().last_assignment_pos.get(symbol) {
            return Ok(pos < 0);
        }
        Ok(self.is_symbol_assigned(symbol)?
            && self
                .links
                .symbol_cold()
                .last_assignment_pos
                .get(symbol)
                .is_some_and(|pos| pos < 0))
    }

    /// tsc-port: isSymbolAssigned @6.0.3
    /// tsc-hash: 21f5b82c9471f79e17d61052683107b8e44fd59d90c11faf9ddf62da63111bd4
    /// tsc-span: _tsc.js:71486-71492
    pub(crate) fn is_symbol_assigned(&mut self, symbol: SymbolId) -> CheckResult<bool> {
        Ok(!self.is_past_last_assignment(symbol, None)?)
    }

    /// tsc-port: isPastLastAssignment @6.0.3
    /// tsc-hash: 4575c28648468629a2d9c45b111040618cf185a3e7a5c6b4308e0807c1839c1d
    /// tsc-span: _tsc.js:71493-71506
    ///
    /// tsc's `!symbol.lastAssignmentPos` treats BOTH the unmarked
    /// state and position 0 as "no assignment" (JS falsiness) — kept
    /// faithfully. tsc cannot fail inside the marking pass; ours can
    /// unwind (getResolvedSymbol), so the AssignmentsMarked latch
    /// REVERTS on Err — a re-query re-marks instead of trusting a
    /// half-marked container (the unwind invariant).
    pub(crate) fn is_past_last_assignment(
        &mut self,
        symbol: SymbolId,
        location: Option<NodeId>,
    ) -> CheckResult<bool> {
        if let Some(pos) = self.links.final_last_assignment_pos(symbol) {
            return Ok(self.is_past_assignment_position(pos, location));
        }
        let Some(value_declaration) = self.binder.symbol(symbol).value_declaration else {
            return Ok(false);
        };
        let Some(parent) = self.find_ancestor(Some(value_declaration), |state, n| {
            if state.is_function_or_source_file(n) {
                crate::expr::Ancestor::Yes
            } else {
                crate::expr::Ancestor::No
            }
        }) else {
            return Ok(false);
        };
        if !self
            .links
            .node_fields(parent)
            .check_flags()
            .intersects(NodeCheckFlags::ASSIGNMENTS_MARKED)
        {
            self.links.or_node_check_flags(
                self.speculation_depth,
                parent,
                NodeCheckFlags::ASSIGNMENTS_MARKED,
            );
            if !self.has_parent_with_assignments_marked(parent) {
                self.assignment_marking_depth += 1;
                let marked = self.mark_node_assignments(parent);
                self.assignment_marking_depth -= 1;
                if marked.is_err() {
                    self.links.clear_node_check_flags(
                        self.speculation_depth,
                        parent,
                        NodeCheckFlags::ASSIGNMENTS_MARKED,
                    );
                }
                marked?;
            }
        }
        let pos = self.links.symbol_cold().last_assignment_pos.get(symbol);
        // The container is marked. Outside a marking walk that is the end of
        // the field's writes for this symbol (inside one, a container up the
        // tree may still be on its way through the symbol's assignments).
        if self.assignment_marking_depth == 0 {
            self.links.keep_final_last_assignment_pos(symbol, pos);
        }
        Ok(self.is_past_assignment_position(pos, location))
    }

    /// The answer of `isPastLastAssignment` from the position: tsc's
    /// `!symbol.lastAssignmentPos || location && abs(pos) < location.pos`.
    #[inline]
    fn is_past_assignment_position(&self, pos: Option<i64>, location: Option<NodeId>) -> bool {
        match pos {
            None | Some(0) => true,
            Some(pos) => location.is_some_and(|location| {
                (pos.unsigned_abs() as usize) < self.pos_of(location) as usize
            }),
        }
    }

    /// tsc-port: isSomeSymbolAssigned @6.0.3
    /// tsc-hash: eaf58fff03c42260e23b4ddfa301747a15b3f2301b6af193fc0b9935b256aa65
    /// tsc-span: _tsc.js:71507-71510
    pub(crate) fn is_some_symbol_assigned(
        &mut self,
        root_declaration: NodeId,
    ) -> CheckResult<bool> {
        debug_assert!(matches!(
            self.kind_of(root_declaration),
            SyntaxKind::VariableDeclaration | SyntaxKind::Parameter
        ));
        let name = match self.data_of(root_declaration) {
            NodeData::VariableDeclaration(data) => data.name,
            NodeData::Parameter(data) => data.name,
            _ => None,
        };
        match name {
            Some(name) => self.is_some_symbol_assigned_worker(name),
            None => Ok(false),
        }
    }

    /// tsc-port: isSomeSymbolAssignedWorker @6.0.3
    /// tsc-hash: fef48cbb2f53792c2b75f29bef411642cdff57c654c9de70aba38154506940ae
    /// tsc-span: _tsc.js:71511-71516
    fn is_some_symbol_assigned_worker(&mut self, node: NodeId) -> CheckResult<bool> {
        if self.kind_of(node) == SyntaxKind::Identifier {
            let Some(parent) = self.parent_of(node) else {
                return Ok(false);
            };
            let Some(symbol) = self.get_symbol_of_declaration_opt(parent) else {
                return Ok(false);
            };
            return self.is_symbol_assigned(symbol);
        }
        let elements = match self.data_of(node) {
            NodeData::ObjectBindingPattern(data) => data.elements,
            NodeData::ArrayBindingPattern(data) => data.elements,
            _ => None,
        };
        let Some(elements) = elements else {
            return Ok(false);
        };
        for element in self.nodes_of(Some(elements)) {
            if self.kind_of(element) == SyntaxKind::OmittedExpression {
                continue;
            }
            let name = match self.data_of(element) {
                NodeData::BindingElement(data) => data.name,
                _ => None,
            };
            if let Some(name) = name {
                if self.is_some_symbol_assigned_worker(name)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// tsc-port: hasParentWithAssignmentsMarked @6.0.3
    /// tsc-hash: 021a92e7834f4fb14b5447f995179587d2b69dff7f44c5175f6354550c9a6fda
    /// tsc-span: _tsc.js:71517-71519
    fn has_parent_with_assignments_marked(&mut self, node: NodeId) -> bool {
        self.find_ancestor(self.parent_of(node), |state, n| {
            if state.is_function_or_source_file(n)
                && state
                    .links
                    .node_fields(n)
                    .check_flags()
                    .intersects(NodeCheckFlags::ASSIGNMENTS_MARKED)
            {
                crate::expr::Ancestor::Yes
            } else {
                crate::expr::Ancestor::No
            }
        })
        .is_some()
    }

    /// tsc-port: isFunctionOrSourceFile @6.0.3
    /// tsc-hash: 15f0fe3d4c5a37c9c1e2080f332ef40d7f2faaaccae838b5265289e598febc1a
    /// tsc-span: _tsc.js:71520-71522
    fn is_function_or_source_file(&self, node: NodeId) -> bool {
        let kind = self.kind_of(node);
        node_util::is_function_like_declaration_kind(kind) || kind == SyntaxKind::SourceFile
    }

    /// tsc-port: markNodeAssignments @6.0.3
    /// tsc-hash: 1affd0e5d028cef40a79b696dd8b5acc4281692ff5c8c355d6601667e1143ed1
    /// tsc-span: _tsc.js:71523-71569
    ///
    /// tsc recurses via forEachChild; deep expression chains exist in
    /// the corpus (M2 ground rule: walkers are ITERATIVE), so this is
    /// an explicit pre-order stack in a suffix of child_scratch. Reverse
    /// only the newly appended children to retain left-to-right order.
    /// Reentrant walks preserve the caller's pending nodes in the prefix.
    ///
    /// A child at which the walk has nothing
    /// to do and below which there is nothing is not pushed
    /// ([`assignment_walk_visits`]): most of a tree's nodes are tokens, and
    /// each cost the walk a push, a pop, a kind read and a call of the child
    /// visitor that found no child. The nodes the step acts on are pushed
    /// and popped in the order they always were.
    fn mark_node_assignments(&mut self, root: NodeId) -> CheckResult<()> {
        let first = self.child_scratch.len();
        self.child_scratch.push(root);
        let result = self.mark_node_assignments_worker(first);
        self.child_scratch.truncate(first);
        result
    }

    fn mark_node_assignments_worker(&mut self, first: usize) -> CheckResult<()> {
        while self.child_scratch.len() > first {
            let node = self.child_scratch.pop().expect("assignment walk node");
            let step = ASSIGNMENT_STEPS[self.kind_of(node) as usize];
            match step {
                AssignmentStep::Skip => continue,
                AssignmentStep::Identifier => {
                    self.mark_identifier_assignment(node)?;
                    continue;
                }
                AssignmentStep::ExportSpecifier => {
                    self.mark_export_specifier_assignment(node)?;
                    continue;
                }
                AssignmentStep::Visit | AssignmentStep::Holder => {}
            }
            let first_child = self.child_scratch.len();
            tsc_syntax::for_each_child(&Published, Published.node(node), |child| {
                let record = Published.node(child);
                if assignment_walk_visits(record.kind, || {
                    // Only identifiers consult their own parent. Usually
                    // this is the node whose children we are visiting.
                    if record.parent == Some(node) {
                        step == AssignmentStep::Holder
                    } else {
                        record.parent.is_some_and(|parent| {
                            ASSIGNMENT_STEPS[Published.node(parent).kind as usize]
                                == AssignmentStep::Holder
                        })
                    }
                }) {
                    self.child_scratch.push(child);
                } else {
                    debug_assert!(
                        record.kind.value() > SyntaxKind::LastToken.value()
                            || tsc_syntax::for_each_child(&Published, record, |_| true).is_none(),
                        "a token has no child for the walk to miss"
                    );
                }
                false
            });
            self.child_scratch[first_child..].reverse();
        }
        Ok(())
    }

    /// Mark a mutable local or parameter written through an identifier.
    fn mark_identifier_assignment(&mut self, node: NodeId) -> CheckResult<()> {
        let assignment_target = self.get_assignment_target_kind(node);
        if assignment_target != crate::expr::AssignmentKind::None {
            let Some(symbol) = self.get_resolved_symbol(node)? else {
                return Ok(());
            };
            let previous = self.links.symbol_cold().last_assignment_pos.get(symbol);
            let has_definite_assignment = assignment_target
                == crate::expr::AssignmentKind::Definite
                || previous.is_some_and(|pos| pos < 0);
            if self.is_parameter_or_mutable_local_variable(symbol) {
                if previous.is_none_or(|pos| pos.abs() != i64::MAX) {
                    let referencing_function = self.find_ancestor(Some(node), |state, n| {
                        if state.is_function_or_source_file(n) {
                            crate::expr::Ancestor::Yes
                        } else {
                            crate::expr::Ancestor::No
                        }
                    });
                    let declaring_function =
                        self.binder
                            .symbol(symbol)
                            .value_declaration
                            .and_then(|declaration| {
                                self.find_ancestor(Some(declaration), |state, n| {
                                    if state.is_function_or_source_file(n) {
                                        crate::expr::Ancestor::Yes
                                    } else {
                                        crate::expr::Ancestor::No
                                    }
                                })
                            });
                    let pos = if referencing_function == declaring_function {
                        let declaration = self
                            .binder
                            .symbol(symbol)
                            .value_declaration
                            .expect("parameter-or-mutable-local has a declaration");
                        self.extend_assignment_position(node, declaration)
                    } else {
                        i64::MAX
                    };
                    self.links.set_symbol_last_assignment_pos(
                        self.speculation_depth,
                        symbol,
                        Some(pos),
                    );
                }
                if has_definite_assignment {
                    let current = self.links.symbol_cold().last_assignment_pos.get(symbol);
                    if let Some(pos) = current {
                        if pos > 0 {
                            self.links.set_symbol_last_assignment_pos(
                                self.speculation_depth,
                                symbol,
                                Some(-pos),
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The ExportSpecifier arm of markNodeAssignments (71549-71565):
    /// a mutable local re-exported by value gets the MAX sentinel
    /// ("assigned somewhere unknowable").
    /// tsrs-native: extracted arm of mark_node_assignments (same span).
    fn mark_export_specifier_assignment(&mut self, node: NodeId) -> CheckResult<()> {
        let Some(data) = self.record_of(node).as_export_specifier() else {
            return Ok(());
        };
        if data.is_type_only {
            return Ok(());
        }
        let Some(name) = data.property_name.or(data.name) else {
            return Ok(());
        };
        let Some(export_declaration) = self
            .parent_of(node)
            .and_then(|named_exports| self.parent_of(named_exports))
        else {
            return Ok(());
        };
        let Some(export_data) = self.record_of(export_declaration).as_export_declaration() else {
            return Ok(());
        };
        if export_data.is_type_only || export_data.module_specifier.is_some() {
            return Ok(());
        }
        if self.kind_of(name) == SyntaxKind::StringLiteral {
            return Ok(());
        }
        let Some(symbol) = self.resolve_entity_name_ex(
            name,
            SymbolFlags::VALUE,
            /*ignore_errors*/ true,
            None,
            /*dont_resolve_alias*/ true,
        )?
        else {
            return Ok(());
        };
        if self.is_parameter_or_mutable_local_variable(symbol) {
            let sign = if self
                .links
                .symbol_cold()
                .last_assignment_pos
                .get(symbol)
                .is_some_and(|pos| pos < 0)
            {
                -1
            } else {
                1
            };
            self.links.set_symbol_last_assignment_pos(
                self.speculation_depth,
                symbol,
                Some(sign * i64::MAX),
            );
        }
        Ok(())
    }

    /// tsc-port: extendAssignmentPosition @6.0.3
    /// tsc-hash: 595fb9c3fc639921a8e3689162a0d996b4245e5e17c5b9cd61257441ce05b2b8
    /// tsc-span: _tsc.js:71570-71591
    ///
    /// The assignment position extends to the END of any enclosing
    /// statement/class that starts after the declaration — a
    /// conservative "the assignment may re-execute anywhere in here"
    /// widening.
    fn extend_assignment_position(&self, node: NodeId, declaration: NodeId) -> i64 {
        let declaration_pos = self.pos_of(declaration);
        let mut pos = self.pos_of(node) as i64;
        let mut current = Some(node);
        while let Some(node) = current {
            if self.pos_of(node) <= declaration_pos {
                break;
            }
            match self.kind_of(node) {
                SyntaxKind::VariableStatement
                | SyntaxKind::ExpressionStatement
                | SyntaxKind::IfStatement
                | SyntaxKind::DoStatement
                | SyntaxKind::WhileStatement
                | SyntaxKind::ForStatement
                | SyntaxKind::ForInStatement
                | SyntaxKind::ForOfStatement
                | SyntaxKind::WithStatement
                | SyntaxKind::SwitchStatement
                | SyntaxKind::TryStatement
                | SyntaxKind::ClassDeclaration => pos = self.end_of(node) as i64,
                _ => {}
            }
            current = self.parent_of(node);
        }
        pos
    }

    // (isConstantVariable lives in evaluate.rs and
    // isParameterOrMutableLocalVariable in functions.rs — both landed
    // during M4; the 6.1 prelude consumes them as-is.)

    // ---- getNarrowedTypeOfSymbol (checkIdentifier's entry type) ----

    /// tsc-port: getNarrowedTypeOfSymbol @6.0.3
    /// tsc-hash: 22f3776b5ae1c8cd1ecef7799b03eb16ccc169f3bfe6b062b5bad3d2bce43ce9
    /// tsc-span: _tsc.js:72001-72062
    ///
    /// Arm 1 (destructured discriminated-union narrowing over the
    /// pattern) is LIVE: it re-resolves the binding element from the
    /// parent's constraint through getFlowTypeOfReference at the
    /// reference's flow node. Arm 2 (context-sensitive rest-parameter
    /// slices) is LIVE for concrete rest types: tsc's only
    /// M6-dependent read is `getInferenceContext(func)?.nonFixingMapper`
    /// (72044) inside the restType computation, and every production
    /// push site still passes a None context until 7.4 wires
    /// inferTypeArguments (7.1 made contexts constructible; the
    /// mapper read through None is instantiateType(T, undefined) = T).
    ///
    /// The restType computation follows tsc's order — nonFixingMapper
    /// instantiation FIRST, then getReducedApparentType — and proceeds
    /// directly into the union-of-tuples gate even when the reduced
    /// type retains type-variable constituents.
    pub(crate) fn get_narrowed_type_of_symbol(
        &mut self,
        symbol: SymbolId,
        location: NodeId,
    ) -> CheckResult<TypeId> {
        let ty = self.get_type_of_symbol(symbol)?;
        let Some(declaration) = self.binder.symbol(symbol).value_declaration else {
            return Ok(ty);
        };
        if self.kind_of(declaration) == SyntaxKind::BindingElement {
            if let Some(narrowed) = self.narrowed_binding_element_type(declaration, location)? {
                return Ok(narrowed);
            }
        }
        if self.kind_of(declaration) == SyntaxKind::Parameter {
            let Some(data) = self.record_of(declaration).as_parameter() else {
                return Ok(ty);
            };
            if data.r#type.is_none()
                && data.initializer.is_none()
                && data.dot_dot_dot_token.is_none()
            {
                let Some(func) = self.parent_of(declaration) else {
                    return Ok(ty);
                };
                let parameters = self.nodes_of(match_record! { self.record_of(func), {
                    as_function_expression(f) => f.parameters,
                    as_arrow_function(f) => f.parameters,
                    as_function_declaration(f) => f.parameters,
                    as_method_declaration(f) => f.parameters,
                    _ => None,
                }});
                if parameters.len() >= 2
                    && self.is_context_sensitive_function_or_object_literal_method(func)?
                {
                    let contextual_signature = self.get_contextual_signature(func)?;
                    if let Some(contextual_signature) = contextual_signature {
                        let (rest_parameter, has_rest) = {
                            let signature = self.signature_of(contextual_signature);
                            (
                                (signature.parameters.len() == 1).then(|| signature.parameters[0]),
                                signature
                                    .flags
                                    .intersects(tsc_types::SignatureFlags::HAS_REST_PARAMETER),
                            )
                        };
                        if let (Some(rest_parameter), true) = (rest_parameter, has_rest) {
                            let rest_symbol_type = self.get_type_of_symbol(rest_parameter)?;
                            // 72044: getReducedApparentType(instantiateType(
                            // declared, getInferenceContext(func)
                            // ?.nonFixingMapper)) — mapper BEFORE the
                            // apparent type, tsc's order. None context
                            // (all production sites until 7.4) skips the
                            // instantiation, matching tsc's `?.` on an
                            // absent context.
                            let mapped = match self.get_inference_context(func) {
                                Some(context) => {
                                    let mapper = self.inference_non_fixing_mapper(context);
                                    self.instantiate_type(rest_symbol_type, Some(mapper))?
                                }
                                None => rest_symbol_type,
                            };
                            let rest_type = self.get_reduced_apparent_type(mapped)?;
                            let is_union_of_tuples =
                                self.tables.flags_of(rest_type).intersects(TypeFlags::UNION)
                                    && self.every_type(rest_type, |state, t| {
                                        state.tables.is_tuple_type(t)
                                    });
                            // Gate order is tsc's: the isSomeSymbolAssigned
                            // sweep (a marking pass with side effects) runs
                            // only behind the union-of-tuples test.
                            if is_union_of_tuples && !self.some_parameter_assigned(&parameters)? {
                                let narrowed_type = self.get_flow_type_of_reference_at(
                                    func, rest_type, rest_type, None, location,
                                )?;
                                let has_this_parameter = parameters
                                    .first()
                                    .and_then(|&first| match self.data_of(first) {
                                        NodeData::Parameter(parameter) => parameter.name,
                                        _ => None,
                                    })
                                    .is_some_and(|name| self.is_this_identifier(name));
                                let Some(position) =
                                    parameters.iter().position(|&p| p == declaration)
                                else {
                                    return Ok(ty);
                                };
                                let index =
                                    position as i64 - if has_this_parameter { 1 } else { 0 };
                                let index_type = self.tables.get_number_literal_type(index as f64);
                                return self.get_indexed_access_type(
                                    narrowed_type,
                                    index_type,
                                    tsc_types::AccessFlags::NONE,
                                    None,
                                    None,
                                    None,
                                );
                            }
                        }
                    }
                }
            }
        }
        Ok(ty)
    }

    /// The `some(func.parameters, isSomeSymbolAssigned)` composition
    /// (getNarrowedTypeOfSymbol 72045) — the fallible-some over the
    /// parameter list.
    /// tsrs-native: fallible-some instance.
    fn some_parameter_assigned(&mut self, parameters: &[NodeId]) -> CheckResult<bool> {
        for &parameter in parameters {
            if self.is_some_symbol_assigned(parameter)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Arm 1 of getNarrowedTypeOfSymbol (72006-72039): a
    /// non-rest, non-initialized binding element in a ≥2-element
    /// pattern under a const/parameter root, whose parent's constraint
    /// is a union, re-resolves through the flow at `location`.
    /// tsrs-native: extracted arm of get_narrowed_type_of_symbol
    /// (same span; the InCheckIdentifier re-entrance latch clears on
    /// unwind).
    fn narrowed_binding_element_type(
        &mut self,
        declaration: NodeId,
        location: NodeId,
    ) -> CheckResult<Option<TypeId>> {
        let Some(data) = self.record_of(declaration).as_binding_element() else {
            return Ok(None);
        };
        if data.initializer.is_some() || data.dot_dot_dot_token.is_some() {
            return Ok(None);
        }
        let Some(pattern) = self.parent_of(declaration) else {
            return Ok(None);
        };
        let element_count = match_record! { self.record_of(pattern), {
            as_object_binding_pattern(p) => p.elements,
            as_array_binding_pattern(p) => p.elements,
            _ => None,
        }}
        .map(|elements| self.binder.node_array(elements).nodes.len())
        .unwrap_or(0);
        if element_count < 2 {
            return Ok(None);
        }
        let Some(parent) = self.parent_of(pattern) else {
            return Ok(None);
        };
        let root_declaration = node_util::get_root_declaration(&Published, parent);
        // tsgo getNarrowedTypeOfSymbol: a reference in the root declaration's
        // own initializer, in the same flow container, is not narrowed; the
        // destructured type would depend on itself.
        let root_initializer = match self.data_of(root_declaration) {
            NodeData::VariableDeclaration(data) => data.initializer,
            NodeData::Parameter(data) => data.initializer,
            _ => None,
        };
        if root_initializer.is_some_and(|initializer| {
            self.is_node_descendant_of(location, initializer)
                && self.get_control_flow_container(declaration)
                    == self.get_control_flow_container(location)
        }) {
            return Ok(None);
        }
        let root_is_const_variable = self.kind_of(root_declaration)
            == SyntaxKind::VariableDeclaration
            && self
                .get_combined_node_flags_cached(root_declaration)
                .intersects(NodeFlags::CONSTANT);
        let root_is_parameter = self.kind_of(root_declaration) == SyntaxKind::Parameter;
        if !root_is_const_variable && !root_is_parameter {
            return Ok(None);
        }
        if self
            .links
            .node_fields(parent)
            .check_flags()
            .intersects(NodeCheckFlags::IN_CHECK_IDENTIFIER)
        {
            return Ok(None);
        }
        self.links.or_node_check_flags(
            self.speculation_depth,
            parent,
            NodeCheckFlags::IN_CHECK_IDENTIFIER,
        );
        let parent_type_result =
            self.get_type_for_binding_element_parent(parent, CheckMode::NORMAL);
        // The re-entrance latch clears BEFORE the `?` (unwind
        // invariant: no InCheckIdentifier residue).
        self.links.clear_node_check_flags(
            self.speculation_depth,
            parent,
            NodeCheckFlags::IN_CHECK_IDENTIFIER,
        );
        let Some(parent_type) = parent_type_result? else {
            return Ok(None);
        };
        let parent_type_constraint =
            self.map_type_result(parent_type, |state, t| state.get_base_constraint_or_type(t))?;
        if !self
            .tables
            .flags_of(parent_type_constraint)
            .intersects(TypeFlags::UNION)
        {
            return Ok(None);
        }
        if root_is_parameter && self.is_some_symbol_assigned(root_declaration)? {
            return Ok(None);
        }
        let narrowed_type = self.get_flow_type_of_reference_at(
            pattern,
            parent_type_constraint,
            parent_type_constraint,
            None,
            location,
        )?;
        if self
            .tables
            .flags_of(narrowed_type)
            .intersects(TypeFlags::NEVER)
        {
            return Ok(Some(self.tables.intrinsics.never));
        }
        Ok(Some(self.get_binding_element_type_from_parent_type(
            declaration,
            narrowed_type,
            /*no_tuple_bounds_check*/ true,
        )?))
    }
}

/// The parents below which an identifier can be (part of) an assignment's
/// target: the kinds at which [`CheckerState::get_assignment_target`] does
/// not return `None` at once. Below any other parent an identifier is no
/// target, whatever lies above.
const fn holds_assignment_targets(parent: SyntaxKind) -> bool {
    matches!(
        parent,
        SyntaxKind::BinaryExpression
            | SyntaxKind::PrefixUnaryExpression
            | SyntaxKind::PostfixUnaryExpression
            | SyntaxKind::ForInStatement
            | SyntaxKind::ForOfStatement
            | SyntaxKind::ParenthesizedExpression
            | SyntaxKind::ArrayLiteralExpression
            | SyntaxKind::SpreadElement
            | SyntaxKind::NonNullExpression
            | SyntaxKind::SpreadAssignment
            | SyntaxKind::ShorthandPropertyAssignment
            | SyntaxKind::PropertyAssignment
    )
}

// The child filter and the walk itself classify the same kinds. Do
// the type-node and target-holder tests once, when building the table.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AssignmentStep {
    Skip,
    Identifier,
    ExportSpecifier,
    Visit,
    Holder,
}

const ASSIGNMENT_STEPS: [AssignmentStep; SyntaxKind::Count as usize + 1] = {
    let mut steps = [AssignmentStep::Skip; SyntaxKind::Count as usize + 1];
    let mut i = 0;
    while i < steps.len() {
        if let Some(kind) = SyntaxKind::from_u16(i as u16) {
            steps[i] = match kind {
                SyntaxKind::Identifier => AssignmentStep::Identifier,
                SyntaxKind::ExportSpecifier => AssignmentStep::ExportSpecifier,
                SyntaxKind::InterfaceDeclaration
                | SyntaxKind::TypeAliasDeclaration
                | SyntaxKind::EnumDeclaration => AssignmentStep::Skip,
                _ if kind.value() <= SyntaxKind::LastToken.value()
                    || crate::resolve::type_node_kind(kind) =>
                {
                    AssignmentStep::Skip
                }
                _ if holds_assignment_targets(kind) => AssignmentStep::Holder,
                _ => AssignmentStep::Visit,
            };
        }
        i += 1;
    }
    steps
};

/// Tokens have no children. Only an identifier under a potential
/// target holder can itself be an assignment target.
#[inline]
fn assignment_walk_visits(kind: SyntaxKind, below_target_holder: impl FnOnce() -> bool) -> bool {
    match ASSIGNMENT_STEPS[kind as usize] {
        AssignmentStep::Skip => false,
        AssignmentStep::Identifier => below_target_holder(),
        _ => true,
    }
}

#[cfg(test)]
#[path = "../tests/unit/flow/tests.rs"]
mod tests;
