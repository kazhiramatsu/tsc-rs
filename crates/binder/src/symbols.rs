//! m2-binder-steps.md stage 3.1: the Symbol model (core-interfaces §2)
//! and the leading-underscore name escape.

use indexmap::IndexMap;
use std::sync::Arc;

use tsc_store::StoreVec;
use tsc_syntax::NodeId;
use tsc_types::{
    EscapedName, IdentityError, IdentityLease, IdentityRange, IdentitySpace, JsStr, SymbolFlags,
    TRANSIENT_SYMBOL_BIT,
};

pub use tsc_types::InternalSymbolName;
/// Symbol allocation identity. Defined in tsc-rs-types (ty.rs) so
/// Type.symbol can reference symbols without a dependency cycle; the
/// binder owns the arena and the id space.
pub use tsc_types::SymbolId;

/// tsc SymbolTable: ORDERED name → symbol map. Iteration order is
/// observable (member synthesis and display order downstream), so it is
/// insertion order, never hash order. Keys are stored PRE-escaped.
mod table;
pub use table::{EscapedNameSet, NameKey, SymbolTable, EMPTY_SYMBOL_TABLE};

mod declarations;
pub use declarations::{DeclarationItem, DeclarationIter, DeclarationPool, Declarations};

/// core-interfaces §2 (tsc Symbol, D6533). tsc creates `members`/
/// `exports` lazily on first insertion; here an empty table means
/// "absent" — the audit format cannot distinguish the two, and no
/// ported code branches on table existence alone.
#[derive(Clone, PartialEq)]
pub struct Symbol {
    pub flags: SymbolFlags,
    /// tsc escapedName: stored pre-escaped via
    /// [`escape_leading_underscores`]; internal names (`__call`, …)
    /// are inserted verbatim, which is exactly why user `__call`
    /// escapes to `___call` and cannot collide.
    pub escaped_name: EscapedName,
    /// addDeclarationToSymbol: FIRST value declaration wins.
    pub value_declaration: Option<NodeId>,
    pub parent: Option<SymbolId>,
    /// tsc Symbol.declarations and the optional member and export tables.
    details: declarations::SymbolDetails,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<Symbol>() == 24);

impl std::fmt::Debug for Symbol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Symbol")
            .field("flags", &self.flags)
            .field("escaped_name", &self.escaped_name)
            .field("declarations", &self.declarations())
            .field("value_declaration", &self.value_declaration)
            .field("parent", &self.parent)
            .field("extras", &self.details.extras())
            .finish()
    }
}

/// The [`Symbol`] fields most symbols leave empty: the member, export and UMD
/// global-export tables, the JS assignment-declaration members and two
/// binder latches. On first write they share a box with the declaration
/// list header, so symbols without them need no additional pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct SymbolExtras {
    /// tsc Symbol.members. Shared with every checker that resolves this
    /// symbol's members: the binder fills the table in place, readers clone
    /// the handle.
    pub members: Arc<SymbolTable>,
    /// tsc Symbol.exports.
    pub exports: Arc<SymbolTable>,
    /// tsc Symbol.globalExports (bindNamespaceExportDeclaration).
    pub global_exports: Arc<SymbolTable>,
    /// tsc Symbol.exportSymbol: the local ↔ export link installed by
    /// declareModuleMember (about 2% of a program's symbols).
    pub export_symbol: Option<SymbolId>,
    pub const_enum_only_module: Option<bool>,
    pub is_replaceable_by_method: bool,
    /// tsc Symbol.assignmentDeclarationMembers: dynamically named JS
    /// assignments are late-bound when the containing symbol's
    /// members/exports are resolved.
    pub assignment_declaration_members: AssignmentDeclarationMembers,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<SymbolExtras>() <= 48);

/// tsc Symbol.assignmentDeclarationMembers, in insertion order. Only a symbol
/// of JavaScript assignment declarations with computed names has any, so the
/// map is allocated on the first insertion: without one a symbol's extras
/// carry a pointer instead of an inline map, which was most of the record.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AssignmentDeclarationMembers(Option<Box<IndexMap<NodeId, NodeId>>>);

impl AssignmentDeclarationMembers {
    pub fn insert(&mut self, key: NodeId, value: NodeId) -> Option<NodeId> {
        self.0.get_or_insert_with(Box::default).insert(key, value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&NodeId, &NodeId)> {
        self.0.iter().flat_map(|map| map.iter())
    }

    pub fn values(&self) -> impl Iterator<Item = &NodeId> {
        self.0.iter().flat_map(|map| map.values())
    }

    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |map| map.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes the map owns on the heap, by its capacity.
    pub fn heap_bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |map| {
            std::mem::size_of::<IndexMap<NodeId, NodeId>>()
                + map.capacity() * (2 * std::mem::size_of::<NodeId>() + 16)
        })
    }
}

impl From<IndexMap<NodeId, NodeId>> for AssignmentDeclarationMembers {
    /// An empty map is no map: the two compare equal only that way.
    fn from(map: IndexMap<NodeId, NodeId>) -> Self {
        Self((!map.is_empty()).then(|| Box::new(map)))
    }
}

impl Default for SymbolExtras {
    fn default() -> Self {
        Self {
            members: empty_symbol_table(),
            exports: empty_symbol_table(),
            global_exports: empty_symbol_table(),
            export_symbol: None,
            const_enum_only_module: None,
            is_replaceable_by_method: false,
            assignment_declaration_members: AssignmentDeclarationMembers::default(),
        }
    }
}

impl Symbol {
    pub fn new(flags: SymbolFlags, escaped_name: EscapedName) -> Self {
        Self {
            flags,
            escaped_name,
            value_declaration: None,
            parent: None,
            details: declarations::SymbolDetails::new(),
        }
    }

    /// The record of an instantiated symbol. It shares the original's
    /// immutable declaration list for the duration of the check.
    #[inline]
    pub fn instantiated(&self) -> Self {
        Self {
            flags: self.flags | SymbolFlags::TRANSIENT,
            escaped_name: self.escaped_name,
            value_declaration: self.value_declaration,
            parent: self.parent,
            details: self.details.declarations_only(),
        }
    }

    /// Copy the first declaration, reading a singleton directly from the header.
    #[inline]
    pub fn first_declaration(&self) -> Option<NodeId> {
        self.declaration_list().first_node()
    }

    /// tsc Symbol.declarations, in declaration order.
    #[inline]
    pub fn declarations(&self) -> &[NodeId] {
        self.details.declarations()
    }

    /// Install the first declaration if there are no prior declarations
    /// or extra fields (including the const-enum-only module flag).
    #[inline]
    pub(crate) fn try_add_first_declaration(&mut self, node: NodeId) -> bool {
        self.details.try_init(node)
    }

    /// The declaration list itself, for a symbol that carries the same
    /// declarations as this one (tsgo copies the slice header).
    pub fn declaration_list(&self) -> Declarations {
        self.details.list()
    }

    /// Give the symbol a declaration list its arena's pool issued (or one
    /// another symbol of a live arena carries).
    pub fn set_declarations(&mut self, declarations: Declarations) {
        self.details.set(declarations);
    }

    /// The fields few symbols set; their defaults when none was written.
    pub fn extras(&self) -> &SymbolExtras {
        static ABSENT: std::sync::OnceLock<SymbolExtras> = std::sync::OnceLock::new();
        match self.details.extras() {
            Some(extras) => extras,
            None => ABSENT.get_or_init(|| SymbolExtras {
                members: Arc::default(),
                exports: Arc::default(),
                global_exports: Arc::default(),
                ..SymbolExtras::default()
            }),
        }
    }

    /// tsc Symbol.members: the members the binder declared on a class,
    /// interface, enum or type literal (empty for most symbols).
    pub fn members(&self) -> &Arc<SymbolTable> {
        &self.extras().members
    }

    /// tsc Symbol.exports: a module's or namespace's exports.
    pub fn exports(&self) -> &Arc<SymbolTable> {
        &self.extras().exports
    }

    /// tsc Symbol.exportSymbol: the export a local symbol stands for.
    #[inline]
    pub fn export_symbol(&self) -> Option<SymbolId> {
        self.details
            .extras()
            .and_then(|extras| extras.export_symbol)
    }

    /// Link a local symbol to its export (declareModuleMember).
    pub fn set_export_symbol(&mut self, export: SymbolId) {
        self.extras_mut().export_symbol = Some(export);
    }

    /// The members table for writing; allocated with the extras on first use.
    pub fn members_mut(&mut self) -> &mut Arc<SymbolTable> {
        &mut self.extras_mut().members
    }

    /// The exports table for writing; allocated with the extras on first use.
    pub fn exports_mut(&mut self) -> &mut Arc<SymbolTable> {
        &mut self.extras_mut().exports
    }

    /// The fields few symbols set, for writing; allocated on first use.
    pub fn extras_mut(&mut self) -> &mut SymbolExtras {
        self.details.extras_mut()
    }

    /// The member, export and global-export tables (none without extras).
    pub fn tables(&self) -> impl Iterator<Item = &Arc<SymbolTable>> {
        self.details
            .extras()
            .into_iter()
            .flat_map(|extras| [&extras.members, &extras.exports, &extras.global_exports])
    }

    /// The member, export and global-export tables, for rewriting.
    pub(crate) fn tables_mut(&mut self) -> impl Iterator<Item = &mut Arc<SymbolTable>> {
        self.details
            .existing_extras_mut()
            .into_iter()
            .flat_map(|extras| {
                [
                    &mut extras.members,
                    &mut extras.exports,
                    &mut extras.global_exports,
                ]
            })
    }
}

/// All symbols created while binding one source file.
///
/// Program-wide id base (M4 5.0): tsc symbols are heap objects with
/// program-unique identity; per-file arenas get the same property by
/// allocating SymbolId from a per-file base (the checker binds file N
/// with the base continuing where file N-1 ended, then allocates its
/// own transient symbols above all files). Single-file paths keep 0.
#[derive(Debug)]
pub struct SymbolArena {
    symbols: StoreVec<Symbol>,
    base: u32,
    lease: Option<IdentityLease>,
    /// The symbols' declaration lists.
    declarations: DeclarationPool,
}

/// Items per declaration room: a document's binder lists are a few hundred
/// items, so small rooms let documents share pages; a checker's are many.
fn declaration_chunk(base: u32) -> u32 {
    if base >= TRANSIENT_SYMBOL_BIT {
        4096
    } else {
        128
    }
}

impl Default for SymbolArena {
    fn default() -> Self {
        Self::with_base(0)
    }
}

/// A copy owns its declaration lists: they are issued again in its own pool.
impl Clone for SymbolArena {
    fn clone(&self) -> Self {
        let mut declarations = DeclarationPool::with_chunk_capacity(declaration_chunk(self.base));
        let mut symbols = self.symbols.clone();
        for symbol in symbols.iter_mut() {
            symbol.set_declarations(declarations.alloc(symbol.declarations()));
        }
        Self {
            symbols,
            base: self.base,
            lease: self.lease.clone(),
            declarations,
        }
    }
}

impl tsc_store::StoreRecord for Symbol {
    const REGION: usize = 3;
}

/// The persistent symbol `id` of a published bind (see `tsc_store`).
#[inline(always)]
pub fn published_symbol(id: SymbolId) -> &'static Symbol {
    tsc_store::get(id.position())
}

impl PartialEq for SymbolArena {
    fn eq(&self, other: &Self) -> bool {
        self.symbols == other.symbols && self.base == other.base
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SymbolIdentityRelocation {
    old: IdentityRange,
    new: IdentityRange,
}

impl SymbolIdentityRelocation {
    pub(crate) fn symbol(&self, id: &mut SymbolId) -> Result<(), IdentityError> {
        if self.old.len() != self.new.len() {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "symbol relocation ranges have different lengths",
            });
        }
        let offset = id
            .index()
            .checked_sub(self.old.start())
            .filter(|offset| *offset < self.old.len())
            .ok_or(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "relocated SymbolId is outside its source arena",
            })?;
        *id = SymbolId::new(self.new.start().checked_add(offset).ok_or(
            IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "relocated SymbolId overflowed",
            },
        )?);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SymbolArenaExhausted {
    pub transient: bool,
    pub limit: u32,
}

impl std::fmt::Display for SymbolArenaExhausted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} symbol identity space exhausted below {}",
            if self.transient {
                "checker-transient"
            } else {
                "persistent"
            },
            self.limit
        )
    }
}

impl std::error::Error for SymbolArenaExhausted {}

impl SymbolArena {
    /// Where the published symbol records are (`StoreVec::published_span`).
    pub fn published_span(&self) -> Option<(usize, usize)> {
        self.symbols.published_span()
    }

    /// Symbol count, the arena's bytes, and the bytes of the symbols' names
    /// and declaration lists; `tables` collects each distinct member/export
    /// table once (they are shared between symbols).
    pub fn memory_usage(
        &self,
        tables: &mut rustc_hash::FxHashMap<*const SymbolTable, usize>,
    ) -> (usize, usize, usize) {
        let mut owned = self.declarations.live_bytes();
        for symbol in &self.symbols {
            owned += symbol.escaped_name.heap_bytes();
            for table in symbol.tables() {
                tables
                    .entry(std::sync::Arc::as_ptr(table))
                    .or_insert_with(|| table.heap_bytes());
            }
            owned += symbol.details.heap_bytes();
        }
        (
            self.symbols.len(),
            self.symbols.len() * std::mem::size_of::<Symbol>(),
            owned,
        )
    }

    pub fn with_base(base: u32) -> Self {
        Self::with_base_and_capacity(base, 0)
    }

    /// An arena at `base` with room for `capacity` symbols before it grows.
    pub fn with_base_and_capacity(base: u32, capacity: usize) -> Self {
        Self {
            symbols: StoreVec::with_capacity(capacity),
            base,
            lease: None,
            declarations: DeclarationPool::with_chunk_capacity(declaration_chunk(base)),
        }
    }

    /// An arena whose symbols are built in the store at `base`, the start
    /// of a range of `room` identities the caller leased before binding (see
    /// [`Self::attach_reserved_identity_lease`]): a bind that keeps to its
    /// room publishes in place. One that outgrows it continues on the heap
    /// and relocates.
    pub fn at_reserved(base: u32, room: u32) -> Self {
        Self {
            symbols: StoreVec::claim_room(base + 1, room),
            base,
            lease: None,
            declarations: DeclarationPool::with_chunk_capacity(declaration_chunk(base)),
        }
    }

    /// A declaration list of `nodes` for a symbol of this arena.
    pub fn declarations_from(&mut self, nodes: &[NodeId]) -> Declarations {
        self.declarations.alloc(nodes)
    }

    /// Give `symbol` the declaration list `nodes`.
    pub fn set_declarations_from(&mut self, symbol: SymbolId, nodes: &[NodeId]) {
        let declarations = self.declarations.alloc(nodes);
        self.symbol_mut(symbol).set_declarations(declarations);
    }

    /// Append `declaration` to `symbol`'s list (addDeclarationToSymbol).
    pub fn push_declaration(&mut self, symbol: SymbolId, declaration: NodeId) {
        let list = self.symbol(symbol).declaration_list();
        let declarations = self.declarations.append(list, declaration);
        self.symbol_mut(symbol).set_declarations(declarations);
    }

    /// Append `declarations` to `symbol`'s list (mergeSymbol).
    pub fn extend_declarations(&mut self, symbol: SymbolId, declarations: &[NodeId]) {
        let list = self.symbol(symbol).declaration_list();
        let joined = self.declarations.extend(list, declarations);
        self.symbol_mut(symbol).set_declarations(joined);
    }

    /// Room for `additional` more symbols without moving the arena: a
    /// checker sizes its transient arena from its share of the program
    /// instead of doubling (and copying 88 bytes per symbol) as it grows.
    pub fn reserve(&mut self, additional: usize) {
        self.symbols.reserve(additional);
    }

    pub fn base(&self) -> u32 {
        self.base
    }

    pub fn identity_lease(&self) -> Option<&IdentityLease> {
        self.lease.as_ref()
    }

    /// One past the last allocated SymbolId — the next arena's base.
    pub fn next_id(&self) -> SymbolId {
        SymbolId::new(
            self.base
                .checked_add(
                    u32::try_from(self.symbols.len()).expect("symbol arena length exceeds u32"),
                )
                .expect("symbol identity space exhausted"),
        )
    }

    pub fn contains(&self, id: SymbolId) -> bool {
        id.index() >= self.base && id.index() < self.next_id().index()
    }

    pub fn alloc(&mut self, flags: SymbolFlags, escaped_name: EscapedName) -> SymbolId {
        self.try_alloc(flags, escaped_name)
            .expect("symbol identity space exhausted")
    }

    pub fn try_alloc(
        &mut self,
        flags: SymbolFlags,
        escaped_name: EscapedName,
    ) -> Result<SymbolId, SymbolArenaExhausted> {
        self.try_push(Symbol::new(flags, escaped_name))
    }

    /// Append an initialized symbol without first writing an empty
    /// record and then looking it up again.
    #[inline]
    pub fn alloc_symbol(&mut self, symbol: Symbol) -> SymbolId {
        self.try_push(symbol)
            .expect("symbol identity space exhausted")
    }

    #[inline]
    fn try_push(&mut self, symbol: Symbol) -> Result<SymbolId, SymbolArenaExhausted> {
        let transient = self.base >= TRANSIENT_SYMBOL_BIT;
        let limit = if transient {
            u32::MAX
        } else {
            TRANSIENT_SYMBOL_BIT
        };
        // The whole half-open range [base, limit) fits in u32. Check
        // the remaining space before narrowing or adding the offset.
        let offset = self.symbols.len();
        if offset >= (limit - self.base) as usize {
            return Err(SymbolArenaExhausted { transient, limit });
        }
        let id = SymbolId::new(self.base + offset as u32);
        self.symbols.push(symbol);
        Ok(id)
    }

    pub(crate) fn identity_relocation(
        &self,
        lease: &IdentityLease,
    ) -> Result<SymbolIdentityRelocation, IdentityError> {
        if self.lease.is_some() {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "symbol arena is already identity-owned",
            });
        }
        if lease.space() != IdentitySpace::Symbol {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "symbol arena received a non-symbol lease",
            });
        }
        let count = u32::try_from(self.symbols.len()).map_err(|_| IdentityError::Exhausted {
            space: IdentitySpace::Symbol,
            requested: u32::MAX,
            limit: TRANSIENT_SYMBOL_BIT,
        })?;
        if lease.range().len() != count {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "symbol lease length differs from the arena allocation count",
            });
        }
        Ok(SymbolIdentityRelocation {
            old: IdentityRange::new(
                self.base,
                self.base
                    .checked_add(count)
                    .ok_or(IdentityError::InvalidLease {
                        space: IdentitySpace::Symbol,
                        detail: "source symbol arena end overflowed",
                    })?,
            ),
            new: lease.range(),
        })
    }

    pub(crate) fn apply_identity_relocation(
        &mut self,
        relocation: SymbolIdentityRelocation,
        lease: IdentityLease,
    ) -> Result<(), IdentityError> {
        for symbol in &mut self.symbols {
            for table in symbol.tables_mut() {
                if !table.is_empty() {
                    relocate_symbol_table_values(Arc::make_mut(table), &relocation)?;
                }
            }
            if let Some(parent) = &mut symbol.parent {
                relocation.symbol(parent)?;
            }
            if let Some(export_symbol) = symbol
                .details
                .existing_extras_mut()
                .and_then(|extras| extras.export_symbol.as_mut())
            {
                relocation.symbol(export_symbol)?;
            }
        }
        self.base = relocation.new.start();
        self.publish(lease);
        Ok(())
    }

    /// Move the symbols to the store at their identities: a Program reads
    /// them there.
    fn publish(&mut self, lease: IdentityLease) {
        self.symbols.publish(lease.range().start() + 1);
        self.lease = Some(lease);
    }

    /// Attach a lease reserved before binding: it starts at the arena base
    /// and may run past the allocated count (leased from the parser's symbol
    /// bound). `Ok(false)` reports an arena that outgrew its reservation and
    /// must relocate instead; nothing is attached in that case.
    pub(crate) fn attach_reserved_identity_lease(
        &mut self,
        lease: IdentityLease,
    ) -> Result<bool, IdentityError> {
        if self.lease.is_some() {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "symbol arena is already identity-owned",
            });
        }
        if lease.space() != IdentitySpace::Symbol {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "symbol arena received a non-symbol lease",
            });
        }
        if lease.range().start() != self.base {
            return Err(IdentityError::InvalidLease {
                space: IdentitySpace::Symbol,
                detail: "reserved symbol lease base differs from the arena base",
            });
        }
        let count = u32::try_from(self.symbols.len()).map_err(|_| IdentityError::Exhausted {
            space: IdentitySpace::Symbol,
            requested: u32::MAX,
            limit: TRANSIENT_SYMBOL_BIT,
        })?;
        if lease.range().len() < count {
            return Ok(false);
        }
        self.publish(lease);
        Ok(true)
    }

    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    pub(crate) fn symbols_mut(&mut self) -> &mut [Symbol] {
        &mut self.symbols
    }

    fn index(&self, id: SymbolId) -> usize {
        assert!(
            id.index() >= self.base,
            "SymbolId below arena base: {id:?} (base {})",
            self.base
        );
        (id.index() - self.base) as usize
    }

    /// The symbol `id`, which this arena holds: one load, as
    /// `TypeTables::type_of` reads a type (the index is checked in debug
    /// builds only).
    #[inline]
    pub fn symbol(&self, id: SymbolId) -> &Symbol {
        debug_assert!(
            id.index() >= self.base && ((id.index() - self.base) as usize) < self.symbols.len(),
            "SymbolId outside its arena: {id:?} (base {}, len {})",
            self.base,
            self.symbols.len()
        );
        self.symbols.record(id.index().wrapping_sub(self.base))
    }

    /// Read a live symbol of the checker's transient arena. Its first
    /// identity is fixed, so the low bits are the record offset without
    /// loading the arena's base. Other arenas (including relocated file
    /// binders) use [`Self::symbol`].
    #[inline]
    pub fn transient_symbol(&self, id: SymbolId) -> &Symbol {
        debug_assert_eq!(self.base, TRANSIENT_SYMBOL_BIT);
        debug_assert_ne!(id.index() & TRANSIENT_SYMBOL_BIT, 0);
        self.symbols.record(id.index() & !TRANSIENT_SYMBOL_BIT)
    }

    /// The symbol `id` if this arena holds it: the checked read for
    /// identities from outside the compiler (the API, the emit resolver).
    pub fn get(&self, id: SymbolId) -> Option<&Symbol> {
        id.index()
            .checked_sub(self.base)
            .and_then(|index| self.symbols.get(index as usize))
    }

    pub fn symbol_mut(&mut self, id: SymbolId) -> &mut Symbol {
        let index = self.index(id);
        &mut self.symbols[index]
    }

    pub fn len(&self) -> usize {
        self.symbols.len()
    }

    pub fn is_empty(&self) -> bool {
        self.symbols.is_empty()
    }
}

pub(crate) fn relocate_symbol_table_values(
    table: &mut SymbolTable,
    relocation: &SymbolIdentityRelocation,
) -> Result<(), IdentityError> {
    for symbol in table.values_mut() {
        relocation.symbol(symbol)?;
    }
    Ok(())
}

// The escape lives in tsc-rs-syntax (the parser factory applies it to
// every Identifier escapedText); re-exported here for binder callers.
pub fn escape_leading_underscores<'a>(raw: impl Into<JsStr<'a>>) -> EscapedName {
    EscapedName::escape(raw.into())
}

pub fn unescape_leading_underscores<'a>(escaped: impl Into<JsStr<'a>>) -> JsStr<'a> {
    let text = escaped.into();
    if text.starts_with("___") {
        text.strip_prefix("_")
            .expect("three underscores start with one")
    } else {
        text
    }
}

/// The empty member table every fresh symbol starts with: one shared
/// allocation per thread, so that binding files on several threads never
/// contends on one reference count (a process-wide table made every symbol
/// creation an atomic write to the same cache line, and the parallel bind
/// six times slower). The first insertion into a symbol's table makes that
/// symbol its own copy.
pub fn empty_symbol_table() -> Arc<SymbolTable> {
    thread_local! {
        static EMPTY: Arc<SymbolTable> = Arc::new(SymbolTable::default());
    }
    EMPTY.with(Arc::clone)
}

impl SymbolArena {
    pub fn record_heap_bytes(&self) -> usize {
        self.symbols.heap_capacity_bytes()
    }
    pub fn declaration_store_bytes(&self) -> usize {
        self.declarations.live_bytes()
    }
}

#[cfg(test)]
#[path = "../tests/unit/symbols/tests.rs"]
mod tests;
