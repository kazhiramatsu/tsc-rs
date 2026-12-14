//! Links tables — the memo policy in one place (greenfield §4.3).
//!
//! Every slot is written ONCE; in-progress states are the explicit
//! `Resolving` value (mirroring tsc's resolving sentinels), never an
//! implicit absence. Speculative checking must not write links: every
//! write asserts the checker-wide speculation depth is zero (the
//! single rule that replaces the quiet/expr_type_cache pollution
//! family). M3 has no speculation yet — the assertion is the contract
//! future stages inherit.
//!
//! Storage: a checker creates millions of link records on a large program,
//! nearly all of which set only a few fields. Each table therefore keeps
//! a small fixed record holding only the fields a large share of records set
//! (or that the relation and instantiation paths read for most identities),
//! and one sparse map per remaining field ([`NodeLinksCold`],
//! [`SymbolLinksCold`], [`TypeLinksCold`]), so a field costs memory only on
//! the records that set it.

use rustc_hash::FxHashMap;
use rustc_hash::FxHashMap as HashMap;
use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::Arc;

use tsc_binder::SymbolId;
use tsc_syntax::NodeId;
use tsc_types::perf::{self, PerfCounter};
use tsc_types::{ConditionalRootId, EscapedName, JsString, TypeId};

use crate::instantiate::MapperId;
use crate::state::{MembersId, SignatureId};

/// One memo slot: Vacant → Resolving → Resolved, one transition each.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum LinkSlot<T> {
    #[default]
    Vacant,
    Resolving,
    Resolved(T),
}

impl<T: Clone> LinkSlot<T> {
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn resolved(&self) -> Option<T> {
        match self {
            LinkSlot::Resolved(value) => Some(value.clone()),
            _ => None,
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn is_resolving(&self) -> bool {
        matches!(self, LinkSlot::Resolving)
    }
}

/// A compiler identity an [`IdSlot`] can hold: every `id_type!` identity,
/// whose index is below `u32::MAX`.
pub trait SlotId: Copy {
    fn slot_index(self) -> u32;
    fn from_slot_index(index: u32) -> Self;
}

macro_rules! slot_ids {
    ($($id:ty),* $(,)?) => {$(
        impl SlotId for $id {
            #[inline]
            fn slot_index(self) -> u32 {
                self.index()
            }

            #[inline]
            fn from_slot_index(index: u32) -> Self {
                Self::new(index)
            }
        }
    )*};
}

slot_ids!(TypeId, SymbolId, SignatureId, MembersId);

/// A [`LinkSlot`] of a compiler identity in four bytes.
///
/// The enum needs a tag beside the identity and takes eight bytes; the
/// fixed link records hold millions of slots, so they store this packed
/// form and convert at the accessors. `raw` is 0 for Vacant, `u32::MAX` for
/// Resolving, and the identity's index plus one for Resolved.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct IdSlot<T> {
    raw: u32,
    id: std::marker::PhantomData<T>,
}

impl<T> Default for IdSlot<T> {
    fn default() -> Self {
        Self {
            raw: 0,
            id: std::marker::PhantomData,
        }
    }
}

impl<T: SlotId> IdSlot<T> {
    const RESOLVING: u32 = u32::MAX;

    /// The slot as a [`LinkSlot`].
    #[inline]
    pub fn get(self) -> LinkSlot<T> {
        match self.raw {
            0 => LinkSlot::Vacant,
            Self::RESOLVING => LinkSlot::Resolving,
            raw => LinkSlot::Resolved(T::from_slot_index(raw - 1)),
        }
    }

    /// As [`LinkSlot::resolved`].
    #[inline]
    pub fn resolved(self) -> Option<T> {
        match self.raw {
            0 | Self::RESOLVING => None,
            raw => Some(T::from_slot_index(raw - 1)),
        }
    }

    /// As [`LinkSlot::is_resolving`].
    #[inline]
    pub fn is_resolving(self) -> bool {
        self.raw == Self::RESOLVING
    }

    /// Store `slot`, returning the previous value.
    #[inline]
    pub fn replace(&mut self, slot: LinkSlot<T>) -> LinkSlot<T> {
        std::mem::replace(self, slot.into()).get()
    }
}

impl<T: SlotId> From<LinkSlot<T>> for IdSlot<T> {
    #[inline]
    fn from(slot: LinkSlot<T>) -> Self {
        let raw = match slot {
            LinkSlot::Vacant => 0,
            LinkSlot::Resolving => Self::RESOLVING,
            LinkSlot::Resolved(id) => {
                let index = id.slot_index();
                assert!(
                    index < Self::RESOLVING - 1,
                    "identity index {index} does not fit a link slot"
                );
                index + 1
            }
        };
        Self {
            raw,
            id: std::marker::PhantomData,
        }
    }
}

impl<T: SlotId + std::fmt::Debug> std::fmt::Debug for IdSlot<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.get().fmt(formatter)
    }
}

/// An absent or present identity, including identities published before the
/// referenced object finishes construction. These fields never store the
/// separate in-progress state used by signatures and sparse memos.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ValueSlot<T>(Option<T>);

impl<T> Default for ValueSlot<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Copy> ValueSlot<T> {
    #[inline]
    pub fn resolved(self) -> Option<T> {
        self.0
    }

    #[inline]
    pub fn get(self) -> LinkSlot<T> {
        self.0.map_or(LinkSlot::Vacant, LinkSlot::Resolved)
    }

    #[inline]
    pub fn is_resolving(self) -> bool {
        false
    }
}

impl<T: SlotId> From<LinkSlot<T>> for ValueSlot<T> {
    #[inline]
    fn from(slot: LinkSlot<T>) -> Self {
        Self(match slot {
            LinkSlot::Vacant => None,
            LinkSlot::Resolved(id) => {
                let index = id.slot_index();
                assert!(
                    index < u32::MAX - 1,
                    "identity index {index} does not fit a link slot"
                );
                Some(id)
            }
            LinkSlot::Resolving => panic!("value-only identity slot cannot store Resolving"),
        })
    }
}

impl<T: Copy + std::fmt::Debug> std::fmt::Debug for ValueSlot<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.get().fmt(formatter)
    }
}

/// A sparse memo whose table presence carries the vacant state. A stored
/// `None` is Resolving and `Some(value)` is Resolved. This keeps the same
/// single-probe reads without a separate enum tag beside a niche-bearing
/// identity or Arc. Every valid identity remains representable.
#[derive(Debug)]
pub struct SparseMemo<K, T> {
    values: FxHashMap<K, Option<T>>,
}

impl<K, T> Default for SparseMemo<K, T> {
    fn default() -> Self {
        Self {
            values: FxHashMap::default(),
        }
    }
}

impl<K: Eq + std::hash::Hash, T: Clone> SparseMemo<K, T> {
    /// A resolved value, cloned exactly when the caller asks for it.
    #[inline]
    pub fn resolved(&self, key: K) -> Option<T> {
        self.values.get(&key).and_then(Clone::clone)
    }

    #[inline]
    pub fn is_resolving(&self, key: K) -> bool {
        matches!(self.values.get(&key), Some(None))
    }

    /// The complete state for callers that previously cloned a LinkSlot.
    #[inline]
    pub fn get(&self, key: K) -> LinkSlot<T> {
        match self.values.get(&key) {
            None => LinkSlot::Vacant,
            Some(None) => LinkSlot::Resolving,
            Some(Some(value)) => LinkSlot::Resolved(value.clone()),
        }
    }

    fn clear(&mut self, key: K) {
        self.values.remove(&key);
    }

    fn replace(&mut self, key: K, value: LinkSlot<T>) -> LinkSlot<T> {
        let old = match value {
            LinkSlot::Vacant => self.values.remove(&key),
            LinkSlot::Resolving => self.values.insert(key, None),
            LinkSlot::Resolved(value) => self.values.insert(key, Some(value)),
        };
        match old {
            None => LinkSlot::Vacant,
            Some(None) => LinkSlot::Resolving,
            Some(Some(value)) => LinkSlot::Resolved(value),
        }
    }

    /// The write_slot protocol, with one entry probe and no value clone.
    fn write(&mut self, key: K, next: LinkSlot<T>) {
        use std::collections::hash_map::Entry;
        match self.values.entry(key) {
            Entry::Vacant(entry) => match next {
                LinkSlot::Vacant => {}
                LinkSlot::Resolving => {
                    perf::bump(PerfCounter::LinksSlotResolvingStarted);
                    note_resolving_transition(false, true);
                    entry.insert(None);
                }
                LinkSlot::Resolved(value) => {
                    perf::bump(PerfCounter::LinksSlotResolvedDirect);
                    entry.insert(Some(value));
                }
            },
            Entry::Occupied(mut entry) => {
                if matches!(next, LinkSlot::Resolving) {
                    return;
                }
                let resolving = entry.get().is_none();
                if resolving && matches!(next, LinkSlot::Resolved(_)) {
                    perf::bump(PerfCounter::LinksSlotResolvedFromResolving);
                }
                note_resolving_transition(resolving, false);
                match next {
                    LinkSlot::Vacant => {
                        entry.remove();
                    }
                    LinkSlot::Resolved(value) => {
                        *entry.get_mut() = Some(value);
                    }
                    LinkSlot::Resolving => unreachable!(),
                }
            }
        }
    }
}

impl<K, T> SparseMemo<K, T> {
    fn memory_usage(&self) -> (usize, usize) {
        (
            self.values.len(),
            self.values.capacity() * (std::mem::size_of::<(K, Option<T>)>() + 1) * 8 / 7,
        )
    }
}

/// A false-by-default sparse flag needs only its identity in a set.
#[derive(Debug)]
pub struct SparseFlag<K> {
    values: rustc_hash::FxHashSet<K>,
}

impl<K> Default for SparseFlag<K> {
    fn default() -> Self {
        Self {
            values: rustc_hash::FxHashSet::default(),
        }
    }
}

impl<K: Eq + std::hash::Hash> SparseFlag<K> {
    #[inline]
    pub fn get(&self, key: K) -> bool {
        self.values.contains(&key)
    }

    fn set(&mut self, key: K, value: bool) {
        if value {
            self.values.insert(key);
        } else {
            self.values.remove(&key);
        }
    }

    fn clear(&mut self, key: K) {
        self.values.remove(&key);
    }
}

impl<K> SparseFlag<K> {
    fn memory_usage(&self) -> (usize, usize) {
        (
            self.values.len(),
            self.values.capacity() * (std::mem::size_of::<K>() + 1) * 8 / 7,
        )
    }
}

/// A sparse optional value: missing means None, so no outer Option tag
/// needs to be stored in a bucket. An optional payload can still be None.
#[derive(Debug)]
pub struct SparseOptional<K, T> {
    values: FxHashMap<K, T>,
}

impl<K, T> Default for SparseOptional<K, T> {
    fn default() -> Self {
        Self {
            values: FxHashMap::default(),
        }
    }
}

impl<K: Eq + std::hash::Hash, T: Copy> SparseOptional<K, T> {
    #[inline]
    pub fn get(&self, key: K) -> Option<T> {
        self.values.get(&key).copied()
    }

    fn set(&mut self, key: K, value: Option<T>) {
        match value {
            Some(value) => {
                self.values.insert(key, value);
            }
            None => {
                self.values.remove(&key);
            }
        }
    }
}

impl<K, T> SparseOptional<K, T> {
    fn memory_usage(&self) -> (usize, usize) {
        (
            self.values.len(),
            self.values.capacity() * (std::mem::size_of::<(K, T)>() + 1) * 8 / 7,
        )
    }
}

/// A links field few records set: its values by identity, where an absent
/// identity reads as the field's default (tsc's unset property).
///
/// A field of a fixed record costs its size on every record of the table; a
/// sparse field costs one hash entry on the records that set it, which is
/// less once fewer than about a third of the records do.
#[derive(Debug)]
pub struct SparseLinks<K, V> {
    values: FxHashMap<K, V>,
    /// The value every absent identity reads.
    absent: V,
}

impl<K, V: Default> Default for SparseLinks<K, V> {
    fn default() -> Self {
        Self {
            values: FxHashMap::default(),
            absent: V::default(),
        }
    }
}

impl<K: Copy + Eq + std::hash::Hash, V: Default> SparseLinks<K, V> {
    /// The value for `key`; the default when it was never written.
    #[inline]
    pub fn get(&self, key: K) -> &V {
        self.values.get(&key).unwrap_or(&self.absent)
    }

    /// The value for `key` for writing, created as the default on first use.
    #[inline]
    fn slot(&mut self, key: K) -> &mut V {
        self.values.entry(key).or_default()
    }

    /// Return `key` to the default (an unwound or retracted write).
    fn clear(&mut self, key: K) {
        self.values.remove(&key);
    }

    /// Store `value` for `key`, returning the previous value (the default
    /// when there was none): one lookup for a write-once check.
    fn replace(&mut self, key: K, value: V) -> V {
        self.values.insert(key, value).unwrap_or_default()
    }
}

impl<K: Copy + Eq + std::hash::Hash, V: Default + PartialEq> SparseLinks<K, V> {
    /// Store `value` for `key`; storing the default removes the entry, so
    /// writing an unset value (`None`, `false`) to a fresh record costs
    /// nothing.
    fn set(&mut self, key: K, value: V) {
        if value == self.absent {
            self.values.remove(&key);
        } else {
            self.values.insert(key, value);
        }
    }
}

impl<K, V> SparseLinks<K, V> {
    /// Whether every identity reads the default. An explicit default can
    /// keep a slot occupied, so only an empty map proves this cheaply.
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Entries and table bytes (memory accounting; heap owned by the values
    /// is not included).
    fn memory_usage(&self) -> (usize, usize) {
        (
            self.values.len(),
            self.values.capacity() * (std::mem::size_of::<(K, V)>() + 1) * 8 / 7,
        )
    }
}

/// An identity a [`CreationOrderLinks`] field can rank: its index among the
/// identities its checker creates, dense from zero - or `None` for one the
/// checker did not create (a persistent symbol), which the field keeps
/// beside its values.
pub trait CreationKey: Copy + Eq + std::hash::Hash {
    fn creation_index(self) -> Option<usize>;
}

impl CreationKey for SymbolId {
    #[inline]
    fn creation_index(self) -> Option<usize> {
        transient_index(self)
    }
}

impl CreationKey for TypeId {
    #[inline]
    fn creation_index(self) -> Option<usize> {
        Some(self.index() as usize)
    }
}

/// A links field written for a record when the record is created - the
/// members a mapped type synthesizes, the properties a union or an
/// intersection synthesizes, a deferred reference's mapper: the values lie
/// one after another in the order of their identities, and an identity's
/// value is found by its rank among the identities that have one (a bit an
/// identity, and a count a word of bits).
///
/// A [`SparseLinks`] map of such a field is a hash entry a record, at the
/// place its hash names. On a program that sets the field on a third of its
/// records every write went to two pages of a table of megabytes, and every
/// doubling of the table moved all of it. Here a write appends, and the
/// values of records created together lie together.
///
/// A value for an identity below one that already has a value (a write out
/// of creation order) and a value for an identity without an index go to a
/// map beside the values: correct at a hash entry's price, for the writes
/// this form is not made for.
#[derive(Debug)]
pub struct CreationOrderLinks<K, V> {
    /// One bit an identity, by its index: set when `values` holds the
    /// identity's value.
    bits: Vec<u64>,
    /// The number of values before each word of `bits`.
    before: Vec<u32>,
    /// The values of the identities whose bit is set, in the order of their
    /// indices.
    values: Vec<V>,
    /// One past the highest index with a bit: an append is a write at or
    /// above it.
    end: usize,
    /// The values written out of creation order, and those of identities
    /// without an index.
    late: FxHashMap<K, V>,
    /// The value every identity without one reads.
    absent: V,
}

impl<K, V: Default> Default for CreationOrderLinks<K, V> {
    fn default() -> Self {
        Self {
            bits: Vec::new(),
            before: Vec::new(),
            values: Vec::new(),
            end: 0,
            late: FxHashMap::default(),
            absent: V::default(),
        }
    }
}

impl<K: CreationKey, V: Default> CreationOrderLinks<K, V> {
    /// The place in `values` of the identity at `index`, when its bit is
    /// set.
    #[inline]
    fn rank(&self, index: usize) -> Option<usize> {
        let word = *self.bits.get(index >> 6)?;
        let bit = 1u64 << (index & 63);
        (word & bit != 0)
            .then(|| self.before[index >> 6] as usize + (word & (bit - 1)).count_ones() as usize)
    }

    /// The value for `key`; the default when it was never written.
    #[inline]
    pub fn get(&self, key: K) -> &V {
        if let Some(rank) = key.creation_index().and_then(|index| self.rank(index)) {
            return &self.values[rank];
        }
        if self.late.is_empty() {
            &self.absent
        } else {
            self.late.get(&key).unwrap_or(&self.absent)
        }
    }

    /// Store `value` for `key`, returning the previous value (the default
    /// when there was none).
    fn replace(&mut self, key: K, value: V) -> V {
        if let Some(index) = key.creation_index() {
            if let Some(rank) = self.rank(index) {
                return std::mem::replace(&mut self.values[rank], value);
            }
            if index >= self.end {
                let word = index >> 6;
                while self.bits.len() <= word {
                    self.bits.push(0);
                    self.before.push(self.values.len() as u32);
                }
                self.bits[word] |= 1 << (index & 63);
                self.values.push(value);
                self.end = index + 1;
                return V::default();
            }
        }
        self.late.insert(key, value).unwrap_or_default()
    }

    /// Entries and table bytes (memory accounting; heap owned by the values
    /// is not included).
    fn memory_usage(&self) -> (usize, usize) {
        (
            self.values.len() + self.late.len(),
            self.bits.capacity() * std::mem::size_of::<u64>()
                + self.before.capacity() * std::mem::size_of::<u32>()
                + self.values.capacity() * std::mem::size_of::<V>()
                + self.late.capacity() * (std::mem::size_of::<(K, V)>() + 1) * 8 / 7,
        )
    }
}

impl<K: CreationKey, V: Default + PartialEq> CreationOrderLinks<K, V> {
    /// Store `value` for `key`. Storing the default unsets the identity: its
    /// place among the values, once taken, then holds the default.
    fn set(&mut self, key: K, value: V) {
        if value == self.absent {
            if let Some(rank) = key.creation_index().and_then(|index| self.rank(index)) {
                self.values[rank] = value;
            } else {
                self.late.remove(&key);
            }
        } else {
            self.replace(key, value);
        }
    }
}

/// A symbol's last assignment position once nothing can change it, for the
/// symbols asked most recently.
///
/// `isPastLastAssignment` is asked for every narrowable reference to a
/// parameter or a local. Each request walked from the symbol's declaration
/// up to its function or file, read that container's links for the "marked"
/// flag and probed the sparse position field. Once the container's
/// assignments are marked the position is final: every assignment to a
/// parameter or a local lies inside the function that declares it, and a
/// container nested in a marked one is never walked again. A slot keeps the
/// final position of the last symbol asked that maps to it; a later write of
/// the field for that symbol empties the slot.
#[derive(Debug, Default)]
pub(crate) struct LastAssignmentFront {
    /// Empty until the first kept position, then [`Self::SLOTS`] slots.
    slots: Vec<LastAssignmentSlot>,
}

#[derive(Clone, Copy, Debug, Default)]
struct LastAssignmentSlot {
    /// The symbol's store position; zero for an empty slot.
    symbol: u32,
    /// `Some(position)` flattened: whether the field is set, and its value.
    assigned: bool,
    position: i64,
}

impl LastAssignmentFront {
    /// One page: sixteen bytes a slot.
    const SLOTS: usize = 1 << 10;

    #[inline]
    fn slot(symbol: SymbolId) -> usize {
        (symbol.position().wrapping_mul(0x9E37_79B1) >> 22) as usize
    }

    /// The kept final position of `symbol`: `None` when the slot holds
    /// another symbol or nothing, `Some(None)` for a symbol never assigned.
    #[inline]
    fn get(&self, symbol: SymbolId) -> Option<Option<i64>> {
        let slot = self.slots.get(Self::slot(symbol))?;
        (slot.symbol == symbol.position()).then(|| slot.assigned.then_some(slot.position))
    }

    fn put(&mut self, symbol: SymbolId, position: Option<i64>) {
        if self.slots.is_empty() {
            self.slots = vec![LastAssignmentSlot::default(); Self::SLOTS];
        }
        self.slots[Self::slot(symbol)] = LastAssignmentSlot {
            symbol: symbol.position(),
            assigned: position.is_some(),
            position: position.unwrap_or(0),
        };
    }

    fn forget(&mut self, symbol: SymbolId) {
        if let Some(slot) = self.slots.get_mut(Self::slot(symbol)) {
            if slot.symbol == symbol.position() {
                *slot = LastAssignmentSlot::default();
            }
        }
    }
}

/// Sum the memory accounting of a cold struct's sparse fields.
fn sparse_memory_usage<const N: usize>(fields: [(usize, usize); N]) -> (usize, usize) {
    fields
        .into_iter()
        .fold((0, 0), |(entries, bytes), (field_entries, field_bytes)| {
            (entries + field_entries, bytes + field_bytes)
        })
}

// Debug-only census of OPEN `Resolving` sentinels on this thread.
// Every slot writer below reports its transition; the
// abort-unwind invariant reads the census at element/file
// boundaries (check.rs) — a leaked sentinel after an Err unwind is
// the "phantom mid-flight state" bug class the Err-revert twins
// exist for. Thread-local is sound because one program's check runs
// wholly on one thread (the conformance pool parallelizes across
// fixtures, never inside one). Release builds compile the census
// out and always answer 0.
#[cfg(debug_assertions)]
thread_local! {
    static RESOLVING_OPEN: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

#[inline]
fn note_resolving_transition(before: bool, after: bool) {
    #[cfg(debug_assertions)]
    if before != after {
        RESOLVING_OPEN.with(|cell| cell.set(cell.get() + if after { 1 } else { -1 }));
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (before, after);
    }
}

/// tsrs-native: debug census accessor for the abort-unwind
/// invariant (no tsc counterpart). The open-`Resolving` census for
/// this thread; 0 whenever no resolution is mid-flight. Debug builds
/// only — release answers 0.
pub fn debug_resolving_open() -> i64 {
    #[cfg(debug_assertions)]
    {
        RESOLVING_OPEN.with(std::cell::Cell::get)
    }
    #[cfg(not(debug_assertions))]
    {
        0
    }
}

/// tsc NodeLinks (getNodeLinks) — the fields most linked nodes set.
///
/// A checker links most of the nodes it resolves (millions on a large
/// program) and nearly every such node sets one or two of these fields: an
/// identifier its symbol, a type node its type, a call or declaration its
/// signature. The other NodeLinks fields live in [`NodeLinksCold`].
#[derive(Clone, Debug, Default)]
pub struct NodeLinks {
    /// tsc links.resolvedType (per-arm caching in the
    /// getTypeFromTypeNode workers).
    pub resolved_type: ValueSlot<TypeId>,
    /// tsc links.resolvedSignature (getSignatureFromDeclaration 59570).
    pub resolved_signature: IdSlot<SignatureId>,
    /// tsc links.resolvedSymbol (getResolvedSymbol 69389) — the
    /// unknownSymbol failure sentinel is cached like tsc's.
    pub resolved_symbol: ValueSlot<SymbolId>,
    /// tsc NodeLinks.flags (getNodeCheckFlags) — the driver's
    /// TypeChecked bit lands with M4 5.4; later stages OR in their own
    /// bits (a flags word accumulates, unlike the write-once slots).
    pub check_flags: tsc_types::NodeCheckFlags,
}

const _: () = assert!(std::mem::size_of::<NodeLinks>() == 16);

/// The declaration memo keeps its most recent answer at each of 1,024 slots.
/// A collision still reads the full memo. Empty parameter lists have an ID too.
#[derive(Debug, Default)]
struct OuterTypeParameters {
    memo: SparseMemo<NodeId, tsc_types::TypeListId>,
    slots: Vec<Option<(NodeId, tsc_types::TypeListId)>>,
}

impl OuterTypeParameters {
    const SLOTS: usize = 1024;

    #[inline]
    fn get(&mut self, declaration: NodeId) -> Option<tsc_types::TypeListId> {
        let slot = self
            .slots
            .get_mut(declaration.position() as usize % Self::SLOTS)?;
        if let Some((key, list)) = *slot {
            if key == declaration {
                return Some(list);
            }
        }
        let list = self.memo.resolved(declaration)?;
        *slot = Some((declaration, list));
        Some(list)
    }

    fn set(&mut self, declaration: NodeId, list: tsc_types::TypeListId) {
        self.memo.write(declaration, LinkSlot::Resolved(list));
        if self.slots.is_empty() {
            self.slots = vec![None; Self::SLOTS];
        }
        self.slots[declaration.position() as usize % Self::SLOTS] = Some((declaration, list));
    }

    fn memory_usage(&self) -> (usize, usize) {
        let (entries, bytes) = self.memo.memory_usage();
        (
            entries,
            bytes + std::mem::size_of_val(self.slots.as_slice()),
        )
    }
}

/// An array literal's (first, last) spread element indices.
pub type SpreadIndices = (Option<u32>, Option<u32>);

/// The NodeLinks fields few nodes set, one sparse map per field (see
/// [`SparseLinks`]).
#[derive(Debug, Default)]
pub struct NodeLinksCold {
    /// tsc links.resolvedJSDocType
    /// (getTypeFromJSDocValueReference 60406): the value-derived
    /// JSDoc type is cached separately from the enclosing type
    /// reference result.
    pub resolved_jsdoc_type: SparseMemo<NodeId, TypeId>,
    /// tsc NodeLinks.flags & EnumValuesComputed (85582) on
    /// EnumDeclaration nodes. Unlike tsc this REVERTS on CheckAbort
    /// unwind so a later query recomputes the tail of the member list.
    pub enum_values_computed: SparseFlag<NodeId>,
    /// tsc NodeLinks.calculatedFlags (calculateNodeCheckFlagWorker 88132):
    /// which lazily computed NodeCheckFlags groups have already been
    /// derived for an unchecked (noCheck / excluded) source. Emit-only.
    pub calculated_flags: SparseLinks<NodeId, tsc_types::NodeCheckFlags>,
    /// tsc NodeLinks.isVisible (isDeclarationVisible 55591 and the
    /// declaration-emit alias painters). This is the deliberate MONOTONE
    /// exception to the table's write-once policy: absent→false,
    /// absent→true, and false→true are valid; true is absorbing. Emit and
    /// check-phase writers are forbidden in speculative contexts.
    pub(crate) is_visible: SparseLinks<NodeId, Option<bool>>,
    /// tsc links.containsArgumentsReference
    /// (containsArgumentsReference 59689): syntax-and-binding-stable
    /// result of the function-body traversal.
    pub contains_arguments_reference: SparseLinks<NodeId, Option<bool>>,
    /// tsc links.hasReportedStatementInAmbientContext
    /// (checkGrammarStatementInAmbientContext 90341): the once-flag on
    /// the offending statement OR its enclosing block. Stays false when
    /// grammarErrorOnFirstToken is parse-diagnostics-suppressed, like
    /// tsc's `links.x = grammarError(...)` assignment.
    pub has_reported_statement_in_ambient_context: SparseFlag<NodeId>,
    /// tsc links.contextFreeType (getContextFreeTypeOfExpression 80948).
    pub context_free_type: SparseMemo<NodeId, TypeId>,
    /// tsc links.parameterInitializerContainsUndefined
    /// (parameterInitializerContainsUndefined 71602) on Parameter
    /// nodes — the removeOptionalityFromDeclaredType input.
    pub parameter_initializer_contains_undefined: SparseLinks<NodeId, Option<bool>>,
    /// tsc links.jsxFlags (getIntrinsicTagSymbol 74540/74545) on JSX
    /// opening-like/closing elements — an accumulating flags word.
    pub jsx_flags: SparseLinks<NodeId, tsc_types::JsxFlags>,
    /// tsc links.outerTypeParameters (getObjectTypeInstantiation 63466)
    /// on the instantiated type's declaration node.
    outer_type_parameters: OuterTypeParameters,
    /// tsc links.enumMemberValue (computeEnumMemberValues 85587) on
    /// EnumMember nodes.
    pub enum_member_value: SparseLinks<NodeId, Option<crate::evaluate::EvaluatorResult>>,
    /// tsc links.assertionExpressionType (checkAssertionWorker 77920):
    /// the operand type stashed for checkAssertionDeferred.
    pub assertion_expression_type: SparseLinks<NodeId, Option<TypeId>>,
    /// tsc links.instantiationExpressionTypes (getInstantiationExpressionType
    /// 77980): exprType.id → instantiated result, STORE-BEFORE-ERROR.
    pub instantiation_expression_types:
        SparseLinks<NodeId, Option<rustc_hash::FxHashMap<TypeId, TypeId>>>,
    /// tsc links.spreadIndices (getContextualType's ArrayLiteral arm
    /// 73520): (first, last) spread element indices, computed once per
    /// array literal (getSpreadIndices 73248).
    pub spread_indices: SparseLinks<NodeId, Option<SpreadIndices>>,
    /// tsc links.nonExistentPropCheckCache (reportNonexistentProperty
    /// 75417): `{typeId}|{isUncheckedJS}` dedupe keys. Trial-local
    /// insertions are visible to re-entry and restored at the boundary.
    pub non_existent_prop_check_cache: SparseLinks<NodeId, rustc_hash::FxHashSet<String>>,
    /// tsc links.resolvedJsxElementAttributesType
    /// (getIntrinsicAttributesTypeFromJsxOpeningLikeElement 74731) —
    /// compute-once; written only on success so a CheckAbort unwind
    /// re-computes.
    pub resolved_jsx_element_attributes_type: SparseLinks<NodeId, Option<TypeId>>,
    /// tsc sourceFileLinks.jsxFragmentType (getJSXFragmentType 77373)
    /// on SourceFile nodes — the per-file fragment factory type memo
    /// (errorType is a real cached verdict, matching tsc).
    pub jsx_fragment_type: SparseLinks<NodeId, Option<TypeId>>,
    /// tsc links.decoratorSignature (getESDecoratorCallSignature 78574 /
    /// getLegacyDecoratorCallSignature 78616) on the DECORATED node —
    /// Some(anySignature) is tsc's "no signature" sentinel.
    pub decorator_signature: SparseLinks<NodeId, Option<SignatureId>>,
}

impl NodeLinksCold {
    fn memory_usage(&self) -> (usize, usize) {
        let Self {
            resolved_jsdoc_type,
            enum_values_computed,
            calculated_flags,
            is_visible,
            contains_arguments_reference,
            has_reported_statement_in_ambient_context,
            context_free_type,
            parameter_initializer_contains_undefined,
            jsx_flags,
            outer_type_parameters,
            enum_member_value,
            assertion_expression_type,
            instantiation_expression_types,
            spread_indices,
            non_existent_prop_check_cache,
            resolved_jsx_element_attributes_type,
            jsx_fragment_type,
            decorator_signature,
        } = self;
        sparse_memory_usage([
            resolved_jsdoc_type.memory_usage(),
            enum_values_computed.memory_usage(),
            calculated_flags.memory_usage(),
            is_visible.memory_usage(),
            contains_arguments_reference.memory_usage(),
            has_reported_statement_in_ambient_context.memory_usage(),
            context_free_type.memory_usage(),
            parameter_initializer_contains_undefined.memory_usage(),
            jsx_flags.memory_usage(),
            outer_type_parameters.memory_usage(),
            enum_member_value.memory_usage(),
            assertion_expression_type.memory_usage(),
            instantiation_expression_types.memory_usage(),
            spread_indices.memory_usage(),
            non_existent_prop_check_cache.memory_usage(),
            resolved_jsx_element_attributes_type.memory_usage(),
            jsx_fragment_type.memory_usage(),
            decorator_signature.memory_usage(),
        ])
    }
}

/// tsc SymbolLinks — the fields a large share of symbol records set: a
/// transient symbol's record, and the view [`LinksTables::symbol`] gives of
/// any symbol.
///
/// Instantiated symbols, the bulk of the records on a large program, carry
/// their check flags, target and mapper. A declared type and a reference
/// meaning are a persistent symbol's (its paged record) and almost never a
/// transient one's (VS Code: 450 and 163 of 5.9 M), so they are read through
/// [`LinksTables::symbol_declared_type`] and
/// [`LinksTables::symbol_is_referenced`]. The other SymbolLinks fields,
/// except the name type most symbol reads consult, live in
/// [`SymbolLinksCold`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SymbolLinks {
    /// tsc links.type (getTypeOfVariableOrParameterOrProperty 56633).
    pub type_of_symbol: ValueSlot<TypeId>,
    /// tsc TransientSymbol links.checkFlags (synthetic union/
    /// intersection properties, createUnionOrIntersectionProperty).
    pub check_flags: tsc_types::CheckFlags,
    /// tsc links.target for CheckFlags::INSTANTIATED symbols
    /// (instantiateSymbol 63455).
    pub target: Option<SymbolId>,
    /// tsc links.mapper for CheckFlags::INSTANTIATED symbols (63456).
    pub mapper: Option<MapperId>,
    /// tsc links.nameType — written by late-bound member binding (5.3);
    /// carried through instantiateSymbol's copy (63460). Few symbols set
    /// it, but instantiation and property access read it for most.
    pub name_type: Option<TypeId>,
}

const _: () = assert!(std::mem::size_of::<SymbolLinks>() == 20);

/// The SymbolLinks of a persistent (binder) symbol: the fields tsc writes on
/// any symbol. Check flags, target, mapper and name type exist only on
/// transient symbols (tsc's `TransientSymbol` links), so a persistent symbol
/// reads them as unset, as `getCheckFlags` answers 0 for it.
#[derive(Clone, Copy, Debug, Default)]
struct PersistentSymbolLinks {
    /// tsc links.declaredType (getDeclaredTypeOfClassOrInterface 57381).
    declared_type: ValueSlot<TypeId>,
    type_of_symbol: ValueSlot<TypeId>,
    /// tsc symbol.isReferenced — a SymbolFlags meaning mask, not a
    /// boolean. resolveName ORs the requested meaning into this field;
    /// the JSX/private-property direct markers write SymbolFlags::All.
    /// Unused type parameters and value declarations consume different
    /// bits of the same merged symbol.
    is_referenced: tsc_types::SymbolFlags,
}

const _: () = assert!(std::mem::size_of::<PersistentSymbolLinks>() == 12);

/// Recent resolved value types of binder symbols. A hit avoids both
/// levels of the paged table. Every persistent write goes through
/// `update_symbol_type`, which records the result or clears the slot.
#[derive(Debug)]
struct RecentSymbolTypes(Box<[Option<(SymbolId, TypeId)>; Self::SLOTS]>);

impl RecentSymbolTypes {
    const SLOTS: usize = 1024;

    #[inline]
    fn slot(id: SymbolId) -> usize {
        id.position() as usize % Self::SLOTS
    }
}

impl Default for RecentSymbolTypes {
    fn default() -> Self {
        Self(Box::new([None; Self::SLOTS]))
    }
}

/// A common symbol's cached type, or a request to finish the query using
/// the sparse persistent page directory.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum SymbolTypeLookup {
    Common(Option<TypeId>),
    Far,
}

/// A persistent symbol as a paged-table key: its index, dense from zero.
#[derive(Clone, Copy, Debug)]
struct PersistentSymbol(SymbolId);

/// The position of a transient symbol in its checker's dense table (`None`
/// for a persistent symbol).
#[inline]
fn transient_index(id: SymbolId) -> Option<usize> {
    let raw = id.index();
    (raw & tsc_types::TRANSIENT_SYMBOL_BIT != 0)
        .then_some((raw & !tsc_types::TRANSIENT_SYMBOL_BIT) as usize)
}

/// A module symbol's specifiers by mode-aware cache key, each with the
/// import attributes type of the ambient module that named it.
pub type ModuleSpecifierCache = std::collections::BTreeMap<JsString, (JsString, Option<TypeId>)>;

/// The SymbolLinks fields few symbols set, one sparse map per field (see
/// [`SparseLinks`]).
#[derive(Debug, Default)]
pub struct SymbolLinksCold {
    /// tsc links.containingType for synthetic properties. Written when the
    /// property is created, like the three fields below: values in creation
    /// order ([`CreationOrderLinks`]).
    pub containing_type: CreationOrderLinks<SymbolId, Option<TypeId>>,
    /// tsc links.mappedType for CheckFlags::MAPPED property symbols
    /// synthesized by resolveMappedTypeMembers (58549), and for
    /// CheckFlags::REVERSE_MAPPED properties (58446/58449).
    pub mapped_type: CreationOrderLinks<SymbolId, Option<TypeId>>,
    /// tsc links.keyType for CheckFlags::MAPPED property symbols
    /// (58551); distinct from nameType after key remapping.
    pub key_type: CreationOrderLinks<SymbolId, Option<TypeId>>,
    /// tsc links.syntheticOrigin (getSpreadSymbol 63052 /
    /// getAnonymousPartialType 62955). Dormant store like the spread pair
    /// below.
    pub synthetic_origin: CreationOrderLinks<SymbolId, Option<SymbolId>>,
    /// tsc links.inferredClassSymbol (mergeJSSymbols 77526-77538): source
    /// symbol-local map from the inferred target symbol id to that
    /// transient merged symbol. The key is the inferred symbol
    /// itself (not necessarily the incoming target), matching tsc's
    /// clone-then-publish protocol. Keyed by compiler-assigned ids and only
    /// ever probed (never iterated), so the lookup-only hasher applies; the
    /// std `RandomState` default would touch thread-local keys every time a
    /// vacant symbol entry is initialized.
    pub inferred_class_symbols: SparseLinks<SymbolId, FxHashMap<SymbolId, SymbolId>>,
    /// tsc links.specifierCache (getSpecifierForModuleSymbol 53088-53107):
    /// mode-aware cache key -> computed module specifier and, as in tsgo,
    /// the import attributes type of the ambient module that named it.
    /// Populated by the dormant h2-7a-m-3 specifier synthesis and never
    /// read by the display path.
    pub specifier_cache: SparseLinks<SymbolId, Option<ModuleSpecifierCache>>,
    /// tsc links.extendedContainersByFile (getAlternativeContainingModules
    /// 49954-49973): per enclosing Program file, the re-exporting module
    /// chains (module, alias) found through that file's imports.
    pub extended_containers_by_file: SparseLinks<SymbolId, FxHashMap<usize, Vec<Vec<SymbolId>>>>,
    /// tsc links.extendedContainers (49976-49988): the program-wide
    /// fallback over every external module, computed once per symbol.
    pub extended_containers: SparseLinks<SymbolId, Option<Vec<Vec<SymbolId>>>>,
    /// tsc SymbolLinks.referenced (markAliasSymbolAsReferenced 71930)
    /// — alias accessibility/emit bookkeeping. This is deliberately
    /// distinct from Symbol.isReferenced ([`LinksTables::symbol_is_referenced`]):
    /// unused locals consume the latter, while alias visibility consumers
    /// read this bit.
    pub alias_referenced: SparseFlag<SymbolId>,
    /// tsc links.typeParameters for generic type-alias symbols
    /// (getDeclaredTypeOfTypeAlias 57416).
    pub type_parameters: SparseLinks<SymbolId, Option<Vec<TypeId>>>,
    /// tsc links.resolvedMembers (getResolvedMembersOrExportsOfSymbol
    /// 57712) — the early⊕late member table of a late-binding
    /// container; equal to `symbol.members` while no late-bindable
    /// member exists (the pre-5.5 slice).
    pub resolved_members: SparseMemo<SymbolId, Arc<tsc_binder::SymbolTable>>,
    /// tsc links.lateSymbol (addDeclarationToLateBoundSymbol 57652) —
    /// the late-bound symbol a member's own binder symbol resolved to.
    pub late_symbol: SparseLinks<SymbolId, Option<SymbolId>>,
    /// tsc links.writeType (getWriteTypeOfAccessors 56787) — the
    /// setter-side type; the WriteType resolution property.
    pub write_type: SparseMemo<SymbolId, TypeId>,
    /// tsc links.resolvedExports (getResolvedMembersOrExportsOfSymbol
    /// 57712, the static resolutionKind) — equal to `symbol.exports`
    /// while no late-bindable static member exists.
    pub resolved_exports: SparseMemo<SymbolId, Arc<tsc_binder::SymbolTable>>,
    /// tsc symbol.lastAssignmentPos (markNodeAssignments 71523): the
    /// last assignment's extended position in document order; NEGATIVE
    /// = a definite-assignment (`x!`-style or sticky), |i64::MAX| =
    /// "assigned in another function" (unknowable). Position 0 is
    /// treated as unmarked by isPastLastAssignment — tsc's JS
    /// falsiness, kept faithfully there.
    pub last_assignment_pos: SparseOptional<SymbolId, i64>,
    /// tsc links.aliasTarget (resolveAlias 49118): Resolving = the
    /// resolvingSymbol sentinel — NOT write-once (the re-entrant
    /// Circular_definition_of_import_alias_0 write and the
    /// sentinel-on-entry unknownSymbol collapse both rewrite it; M4
    /// 5.8d, the resolvedSignature protocol twin).
    pub alias_target: SparseMemo<SymbolId, SymbolId>,
    /// tsgo AliasSymbolLinks.typeOnlyDeclaration (checker/types.go:213): the
    /// first alias declaration of the resolution chain that makes the symbol
    /// usable only in type positions; written once.
    pub type_only_declaration: SparseLinks<SymbolId, Option<NodeId>>,
    /// tsc links.deferralParent / deferralConstituents /
    /// deferralWriteConstituents. Union/intersection properties with more
    /// than two constituent properties retain their recipe and combine it
    /// only when the read or write type is first observed.
    pub deferral_parent: SparseLinks<SymbolId, Option<TypeId>>,
    pub deferral_constituents: SparseLinks<SymbolId, Option<Vec<TypeId>>>,
    pub deferral_write_constituents: SparseLinks<SymbolId, Option<Vec<TypeId>>>,
    /// tsc links.isDiscriminantProperty cache (isDiscriminantProperty
    /// 69562).
    pub is_discriminant_property: SparseLinks<SymbolId, Option<bool>>,
    /// tsc links.isDeclarationWithCollidingName cache
    /// (isSymbolOfDeclarationWithCollidingName 87924).
    pub is_declaration_with_colliding_name: SparseLinks<SymbolId, Option<bool>>,
    /// tsc links.isConstructorDeclaredProperty
    /// (isConstructorDeclaredProperty 56145): the syntax/annotation-stable
    /// classification of JS assignment-declared instance properties.
    pub is_constructor_declared_property: SparseLinks<SymbolId, Option<bool>>,
    /// tsc links.propertyType / constraintType for fresh
    /// CheckFlags::REVERSE_MAPPED properties (58442, 58447/58450).
    pub property_type: SparseLinks<SymbolId, Option<TypeId>>,
    pub constraint_type: SparseLinks<SymbolId, Option<TypeId>>,
    /// tsc links.tupleLabelDeclaration (createTupleTargetType 61170):
    /// the NamedTupleMember/Parameter node behind a synthesized tuple
    /// index property.
    pub tuple_label_declaration: SparseLinks<SymbolId, Option<NodeId>>,
    /// tsc links.uniqueESSymbolType (getESSymbolLikeTypeForNode 63127)
    /// — the per-declaration `unique symbol` type memo.
    pub unique_es_symbol_type: SparseLinks<SymbolId, Option<TypeId>>,
    /// tsgo varianceLinks.variances (getVariancesWorker,
    /// checker/relater.go:1334-1434): Vacant = nil, Resolved = the
    /// measured list. An empty list is also the marker a circular request
    /// stores for a type still being measured (getVariances call sites
    /// answer Ternary.Unknown for it); the measurement replaces it.
    /// Resolving is not used.
    pub variances:
        SparseLinks<SymbolId, LinkSlot<crate::state::SharedList<tsc_types::VarianceFlags>>>,
    /// tsc links.originatingImport (cloneTypeAsModuleType 49769) — the
    /// import-site provenance an interop module clone carries; read by
    /// the invocation-error related-info band (64900/77252): dormant
    /// stores at M4 (related info is not a T0 observable).
    pub originating_import: SparseLinks<SymbolId, Option<NodeId>>,
    /// The parent of the property signature tsc and tsgo fabricate as the
    /// value declaration of the `children` property synthesized from a JSX
    /// element's body (tsgo checker/jsx.go:845-848): the attributes node, or
    /// the opening fragment. The node itself is not fabricated here; the
    /// excess property check (`shouldCheckAsExcessProperty`) reads this
    /// parent.
    pub fabricated_declaration_parent: SparseLinks<SymbolId, Option<NodeId>>,
    /// tsc links.leftSpread/rightSpread (getSpreadType 63024-63025):
    /// the merged-optional-property provenance pair. Dormant stores
    /// at M4 (read by getSyntheticElementAccess-side tooling later);
    /// kept for symbol-shape fidelity, like `synthetic_origin`.
    pub left_spread: SparseLinks<SymbolId, Option<SymbolId>>,
    pub right_spread: SparseLinks<SymbolId, Option<SymbolId>>,
    /// tsc links.typeParametersChecked (checkTypeParameterListsIdentical
    /// 84876) — the once-latch on multi-declaration class/interface
    /// symbols.
    pub type_parameters_checked: SparseFlag<SymbolId>,
    /// tsgo declaredTypeLinks: once per checker, regardless of which
    /// declaration of a merged interface this checker visits first.
    pub interface_checked: SparseFlag<SymbolId>,
    pub index_signatures_checked: SparseFlag<SymbolId>,
    pub enum_checked: SparseFlag<SymbolId>,
    /// tsgo valueSymbolLinks.functionOrConstructorChecked, per checker.
    pub function_or_constructor_checked: SparseFlag<SymbolId>,
    /// tsc links.typeOnlyExportStarMap (getExportsOfModule 49841):
    /// written WITH the module-flavor resolved_exports; names whose
    /// only path in is a type-only `export type *` declaration.
    pub type_only_export_star_map:
        SparseLinks<SymbolId, Option<rustc_hash::FxHashMap<EscapedName, NodeId>>>,
    /// tsc links.exportsChecked (checkExternalModuleExports 86445) —
    /// the per-module once-guard.
    pub exports_checked: SparseFlag<SymbolId>,
    /// tsc links.cjsExportMerged (getCommonJsExportEquals 49697).
    pub cjs_export_merged: SparseLinks<SymbolId, Option<SymbolId>>,
    /// tsc links.immediateTarget (getImmediateAliasedSymbol 50092) —
    /// compute-once; the inner Option is the target (None = tsc
    /// undefined result, still computed).
    pub immediate_target: SparseOptional<SymbolId, Option<SymbolId>>,
}

impl SymbolLinksCold {
    fn memory_usage(&self) -> (usize, usize) {
        let Self {
            containing_type,
            mapped_type,
            key_type,
            synthetic_origin,
            inferred_class_symbols,
            specifier_cache,
            extended_containers_by_file,
            extended_containers,
            alias_referenced,
            type_parameters,
            resolved_members,
            late_symbol,
            write_type,
            resolved_exports,
            last_assignment_pos,
            alias_target,
            type_only_declaration,
            deferral_parent,
            deferral_constituents,
            deferral_write_constituents,
            is_discriminant_property,
            is_declaration_with_colliding_name,
            is_constructor_declared_property,
            property_type,
            constraint_type,
            tuple_label_declaration,
            unique_es_symbol_type,
            variances,
            originating_import,
            fabricated_declaration_parent,
            left_spread,
            right_spread,
            type_parameters_checked,
            interface_checked,
            index_signatures_checked,
            enum_checked,
            function_or_constructor_checked,
            type_only_export_star_map,
            exports_checked,
            cjs_export_merged,
            immediate_target,
        } = self;
        sparse_memory_usage([
            containing_type.memory_usage(),
            mapped_type.memory_usage(),
            key_type.memory_usage(),
            synthetic_origin.memory_usage(),
            inferred_class_symbols.memory_usage(),
            specifier_cache.memory_usage(),
            extended_containers_by_file.memory_usage(),
            extended_containers.memory_usage(),
            alias_referenced.memory_usage(),
            type_parameters.memory_usage(),
            resolved_members.memory_usage(),
            late_symbol.memory_usage(),
            write_type.memory_usage(),
            resolved_exports.memory_usage(),
            last_assignment_pos.memory_usage(),
            alias_target.memory_usage(),
            type_only_declaration.memory_usage(),
            deferral_parent.memory_usage(),
            deferral_constituents.memory_usage(),
            deferral_write_constituents.memory_usage(),
            is_discriminant_property.memory_usage(),
            is_declaration_with_colliding_name.memory_usage(),
            is_constructor_declared_property.memory_usage(),
            property_type.memory_usage(),
            constraint_type.memory_usage(),
            tuple_label_declaration.memory_usage(),
            unique_es_symbol_type.memory_usage(),
            variances.memory_usage(),
            originating_import.memory_usage(),
            fabricated_declaration_parent.memory_usage(),
            left_spread.memory_usage(),
            right_spread.memory_usage(),
            type_parameters_checked.memory_usage(),
            interface_checked.memory_usage(),
            index_signatures_checked.memory_usage(),
            enum_checked.memory_usage(),
            function_or_constructor_checked.memory_usage(),
            type_only_export_star_map.memory_usage(),
            exports_checked.memory_usage(),
            cjs_export_merged.memory_usage(),
            immediate_target.memory_usage(),
        ])
    }
}

/// A type's resolved members, or the lazy member table of a reference whose
/// members are instantiated on demand: four states in four bytes. Zero is
/// vacant; a positive value (as `i32`) is the resolved members' position;
/// [`MembersSlot::PREPARING`] says a lazy table is being prepared; a value
/// above it names a ready lazy table by its index. Every reader of the
/// resolved members sees a lazy state as "not resolved"; the lazy tables'
/// own code reads [`MembersSlot::lazy`], so a property read of a lazy
/// reference finds its table from the word it has just loaded.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub struct MembersSlot(u32);

/// What a [`MembersSlot`] says of a lazy member table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LazyMembers {
    /// No lazy table: the slot is vacant or resolved.
    None,
    /// A table in preparation: a recursive query resolves the ordinary way.
    Preparing,
    /// A ready table, by its index among the checker's lazy tables.
    Ready(u32),
}

impl MembersSlot {
    const PREPARING: u32 = 1 << 31;

    /// The resolved members; `None` while vacant or lazy.
    #[inline]
    pub fn resolved(self) -> Option<MembersId> {
        if (self.0 as i32) > 0 {
            MembersId::from_position(self.0)
        } else {
            None
        }
    }

    /// The slot as a [`LinkSlot`]: resolved, or vacant (a lazy state too).
    #[inline]
    pub fn get(self) -> LinkSlot<MembersId> {
        self.resolved().map_or(LinkSlot::Vacant, LinkSlot::Resolved)
    }

    /// The slot's lazy state.
    #[inline]
    pub(crate) fn lazy(self) -> LazyMembers {
        if self.0 < Self::PREPARING {
            LazyMembers::None
        } else if self.0 == Self::PREPARING {
            LazyMembers::Preparing
        } else {
            LazyMembers::Ready(self.0 - Self::PREPARING - 1)
        }
    }

    fn ready(index: u32) -> Self {
        assert!(
            index < Self::PREPARING - 1,
            "lazy member table index {index} does not fit a members slot"
        );
        Self(Self::PREPARING + 1 + index)
    }
}

impl From<LinkSlot<MembersId>> for MembersSlot {
    #[inline]
    fn from(slot: LinkSlot<MembersId>) -> Self {
        match slot {
            LinkSlot::Vacant => Self(0),
            LinkSlot::Resolved(id) => {
                let position = id.position();
                assert!(
                    position < Self::PREPARING,
                    "members position {position} does not fit a members slot"
                );
                Self(position)
            }
            LinkSlot::Resolving => panic!("a members slot cannot store Resolving"),
        }
    }
}

impl std::fmt::Debug for MembersSlot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.lazy() {
            LazyMembers::None => self.get().fmt(formatter),
            lazy => lazy.fmt(formatter),
        }
    }
}

/// Resolved-members store — tsc keeps these directly on the type
/// object (setStructuredTypeMembers); a side table keeps Type immutable
/// after interning.
///
/// The fields below are the ones a large share of type records set (the
/// resolved members) and the type-parameter constraint caches the relation
/// paths read for most generic types. The other TypeLinks fields live in
/// [`TypeLinksCold`]; an instantiated anonymous type's target and mapper are
/// part of its type record (`TypeData::Object`), written at its creation.
#[derive(Clone, Debug, Default)]
pub struct TypeLinks {
    pub resolved_members: MembersSlot,
    /// tsc TypeParameter.constraint (getConstraintFromTypeParameter
    /// 60103) — Resolved(noConstraintType sentinel) = computed, none.
    pub type_parameter_constraint: ValueSlot<TypeId>,
    /// tsgo ConstrainedType.resolvedBaseConstraint (getResolvedBaseConstraint,
    /// checker.go:27912-27953), the one cache of the top-level and the
    /// nested base-constraint resolutions; the resolution property is
    /// IMMEDIATE_BASE_CONSTRAINT.
    pub resolved_base_constraint: ValueSlot<TypeId>,
}

const _: () = assert!(std::mem::size_of::<TypeLinks>() == 12);

/// The lazily resolved parts of one mapped type. Reading a missing record
/// observes four vacant slots without allocating an index page.
#[derive(Debug, Default)]
pub struct MappedTypeLinks {
    pub parameter: LinkSlot<TypeId>,
    pub constraint: LinkSlot<TypeId>,
    pub template: LinkSlot<TypeId>,
    pub modifiers: LinkSlot<TypeId>,
}

/// Recent answers in one of the two apparent-type tables. Only positive
/// reads populate the slots. Every write also installs the latest answer,
/// including the outer completion of a re-entrant intersection query.
#[derive(Debug)]
struct RecentApparentTypes(Box<[Option<(TypeId, TypeId)>; Self::SLOTS]>);

impl Default for RecentApparentTypes {
    fn default() -> Self {
        Self(Box::new([None; Self::SLOTS]))
    }
}

impl RecentApparentTypes {
    const SLOTS: usize = 128;

    #[inline]
    fn lookup(&mut self, id: TypeId, values: &SparseMemo<TypeId, TypeId>) -> Option<TypeId> {
        let slot = &mut self.0[id.position() as usize % Self::SLOTS];
        if let Some((key, value)) = *slot {
            if key == id {
                debug_assert_eq!(values.resolved(id), Some(value));
                return Some(value);
            }
        }
        let value = values.resolved(id)?;
        *slot = Some((id, value));
        Some(value)
    }

    #[inline]
    fn set(&mut self, id: TypeId, value: TypeId) {
        self.0[id.position() as usize % Self::SLOTS] = Some((id, value));
    }
}

/// The type links that few types set. Four mapped-type slots share a record
/// because they are resolved for the same types.
#[derive(Debug, Default)]
pub struct TypeLinksCold {
    /// tsc TypeParameter.default (getResolvedTypeParameterDefault
    /// 59043) — Resolved(noConstraintType) = computed, none;
    /// Resolved(circularConstraintType) = the cycle sentinel. The
    /// resolvingDefaultType in-flight sentinel is the checker's
    /// in-progress set, so Err unwinds stay re-queryable.
    pub type_parameter_default: SparseLinks<TypeId, ValueSlot<TypeId>>,
    mapped_types: PagedTable<TypeId, MappedTypeLinks>,
    /// tsc MappedType.nameType (58607). The inner None records a mapped
    /// declaration without an `as` clause.
    pub mapped_name_type: SparseLinks<TypeId, LinkSlot<Option<TypeId>>>,
    /// tsc MappedType.containsError, set by a mapped-property type
    /// resolution cycle (58581). This is monotone diagnostic state.
    pub mapped_contains_error: SparseFlag<TypeId>,
    /// tsc MappedType.resolvedApparentType
    /// (getApparentTypeOfMappedType 59071).
    pub mapped_apparent_type: SparseMemo<TypeId, TypeId>,
    /// tsgo IntersectionType.resolvedApparentType (checker.go:22229).
    pub intersection_apparent_type: SparseMemo<TypeId, TypeId>,
    /// tsgo isUniformUnionType (checker.go:28359): whether primitive
    /// union literals have disjoint values, including their enum parents.
    pub uniform_union_type: SparseLinks<TypeId, LinkSlot<bool>>,
    /// tsc ConditionalType resolved arm/constraint caches. They are
    /// checker-owned because conditional types are immutable in the
    /// types arena. `Resolved(None)` is the stored false sentinel for
    /// `resolvedConstraintOfDistributive`.
    pub conditional_true_type: SparseMemo<TypeId, TypeId>,
    pub conditional_false_type: SparseMemo<TypeId, TypeId>,
    pub conditional_inferred_true_type: SparseMemo<TypeId, TypeId>,
    pub conditional_default_constraint: SparseMemo<TypeId, TypeId>,
    pub conditional_constraint_of_distributive: SparseLinks<TypeId, LinkSlot<Option<TypeId>>>,
    /// tsc synthType.syntheticType (getTypeWithSyntheticDefaultImportType
    /// 77789-77821) — the esModuleInterop default-wrap memo stamped on
    /// the module type itself.
    pub synthetic_type: SparseLinks<TypeId, Option<TypeId>>,
    /// tsc synthType.defaultOnlyType
    /// (getTypeWithSyntheticDefaultOnly 77779-77787): the JSON ESM
    /// default-only wrapper memo.
    pub default_only_type: SparseLinks<TypeId, Option<TypeId>>,
    /// tsc type.resolvedIndexType / resolvedStringIndexType
    /// (getIndexTypeForGenericType 61932).
    pub resolved_index_type: SparseMemo<TypeId, TypeId>,
    pub resolved_string_index_type: SparseMemo<TypeId, TypeId>,
    /// tsc type.simplifiedForReading / simplifiedForWriting
    /// (getSimplifiedIndexedAccessType 62471-62475). Resolving IS
    /// tsc's circularConstraintType in-flight sentinel (re-entry
    /// returns the type itself); a CheckAbort unwind reverts to
    /// Vacant per the unwind invariant.
    pub simplified_for_reading: SparseMemo<TypeId, TypeId>,
    pub simplified_for_writing: SparseMemo<TypeId, TypeId>,
    /// tsc type.uniqueLiteralFilledInstantiation (isReducibleIntersection
    /// 59322).
    pub unique_literal_filled_instantiation: SparseMemo<TypeId, TypeId>,
    /// tsc type.permissiveInstantiation (getPermissiveInstantiation
    /// 63815).
    pub permissive_instantiation: SparseMemo<TypeId, TypeId>,
    /// tsc type.restrictiveInstantiation (getRestrictiveInstantiation
    /// 63818; the result self-stamp makes the second write idempotent).
    pub restrictive_instantiation: SparseMemo<TypeId, TypeId>,
    /// tsc TypeReference.cachedEquivalentBaseType
    /// (getSingleBaseForNonAugmentingSubtype 67713), guarded by the
    /// IdenticalBaseTypeCalculated/Exists object flags.
    pub cached_equivalent_base_type: SparseLinks<TypeId, Option<TypeId>>,
    /// tsc Type.pattern (getTypeFromObjectBindingPattern 56522 /
    /// getTypeFromArrayBindingPattern 56541): the destructuring pattern
    /// the type was inferred FROM, under includePatternInType only —
    /// read by getContextualTypeForBinaryOperand's `type.pattern` test
    /// (72946) and the literals band. Checker-side because the types
    /// crate is NodeId-free (like tuple_label_declaration).
    pub pattern: SparseLinks<TypeId, Option<NodeId>>,
    /// tsc TypeReference.literalType (createArrayLiteralType 74039):
    /// the once-per-reference ArrayLiteral-flagged clone.
    pub literal_type: SparseLinks<TypeId, Option<TypeId>>,
    /// tsc unionType.arrayFallbackSignatures (getSignaturesOfType
    /// 59397-59413): the synthesized call signatures for a union of
    /// matching Array/ReadonlyArray members.  A resolved empty slice is
    /// the negative-cache sentinel.
    pub array_fallback_signatures: SparseLinks<TypeId, LinkSlot<crate::state::SignatureIds>>,
    /// tsc unionOrIntersection type.resolvedProperties
    /// (getPropertiesOfUnionOrIntersectionType 58721).
    pub resolved_properties: SparseLinks<TypeId, LinkSlot<crate::state::SymbolIds>>,
    /// tsc unionType.keyPropertyName/constituentMap (getKeyPropertyName
    /// 69612): None name = the "" no-key-property sentinel.
    pub union_key_property: SparseLinks<TypeId, LinkSlot<UnionKeyProperty>>,
    /// tsc unionType.resolvedReducedType (getReducedType 59289 +
    /// getReducedUnionType's self-stamp 59305).
    pub resolved_reduced_type: SparseMemo<TypeId, TypeId>,
    /// tsc TypeReference.mapper (60197): applied to the node-read
    /// arguments in getTypeArguments (60211); set by
    /// getObjectTypeInstantiation's deferred-reference result arm, for the
    /// reference it has just created: values in creation order
    /// ([`CreationOrderLinks`]).
    pub deferred_mapper: CreationOrderLinks<TypeId, Option<MapperId>>,
    /// tsc InterfaceTypeWithDeclaredMembers.declaredProperties/
    /// declaredCallSignatures/declaredConstructSignatures/
    /// declaredIndexInfos (resolveDeclaredMembers 57602) — one
    /// ResolvedMembers holding the OWN members, distinct from
    /// resolved_members (which merges heritage).
    pub declared_members: SparseMemo<TypeId, MembersId>,
    /// tsc InterfaceType.resolvedBaseTypes (getBaseTypes 57218).
    /// MUTABLE like tsc's field: interfaces initialize to [] and push
    /// per base; a mid-cycle reader observes the partial list.
    pub resolved_base_types: SparseLinks<TypeId, Option<crate::state::SharedList<TypeId>>>,
    /// tsc InterfaceType.baseTypesResolved (57224/57244) — set true
    /// even when the resolution stack flags a cycle, freezing whatever
    /// resolvedBaseTypes holds.
    pub base_types_resolved: SparseFlag<TypeId>,
    /// tsc InterfaceType.resolvedBaseConstructorType
    /// (getBaseConstructorTypeOfClass 57146) — the checked extends
    /// expression type; the ResolvedBaseConstructorType resolution
    /// property.
    pub resolved_base_constructor_type: SparseMemo<TypeId, TypeId>,
    /// tsc PromiseOrAwaitedType.promisedTypeOfPromise
    /// (getPromisedTypeOfPromise 82316) — the memoized `then`
    /// onfulfilled parameter type.
    pub promised_type_of_promise: SparseLinks<TypeId, Option<TypeId>>,
    /// tsc PromiseOrAwaitedType.awaitedTypeOfType
    /// (getAwaitedTypeNoAlias 82435) — the memoized awaited unwrap.
    pub awaited_type_of_type: SparseLinks<TypeId, Option<TypeId>>,
    /// tsc type.widened (getWidenedTypeWithContext 68022/68049) —
    /// the context-free widening memo; context-carrying calls bypass
    /// it in both directions.
    pub widened: SparseLinks<TypeId, Option<TypeId>>,
    /// tsgo iterationTypesCache (checker.go:647): getIterationTypesOfIterable's
    /// verdict per type and use CACHE_FLAGS. `No` is the cached
    /// noIterationTypes, which a reporting lookup recomputes without caching.
    pub iteration_types:
        HashMap<crate::iterate::IterationTypesKey, crate::iterate::IterationTypesResult>,
}

impl TypeLinksCold {
    pub fn mapped(&self, ty: TypeId) -> &MappedTypeLinks {
        self.mapped_types.get(ty).unwrap_or(&MappedTypeLinks {
            parameter: LinkSlot::Vacant,
            constraint: LinkSlot::Vacant,
            template: LinkSlot::Vacant,
            modifiers: LinkSlot::Vacant,
        })
    }

    /// The simplifiedForWriting or simplifiedForReading cache.
    pub fn simplified(&self, writing: bool) -> &SparseMemo<TypeId, TypeId> {
        if writing {
            &self.simplified_for_writing
        } else {
            &self.simplified_for_reading
        }
    }

    fn simplified_mut(&mut self, writing: bool) -> &mut SparseMemo<TypeId, TypeId> {
        if writing {
            &mut self.simplified_for_writing
        } else {
            &mut self.simplified_for_reading
        }
    }

    fn memory_usage(&self) -> (usize, usize) {
        let Self {
            type_parameter_default,
            mapped_types,
            mapped_name_type,
            mapped_contains_error,
            mapped_apparent_type,
            intersection_apparent_type,
            uniform_union_type,
            conditional_true_type,
            conditional_false_type,
            conditional_inferred_true_type,
            conditional_default_constraint,
            conditional_constraint_of_distributive,
            synthetic_type,
            default_only_type,
            resolved_index_type,
            resolved_string_index_type,
            simplified_for_reading,
            simplified_for_writing,
            unique_literal_filled_instantiation,
            permissive_instantiation,
            restrictive_instantiation,
            cached_equivalent_base_type,
            pattern,
            literal_type,
            array_fallback_signatures,
            resolved_properties,
            union_key_property,
            resolved_reduced_type,
            deferred_mapper,
            declared_members,
            resolved_base_types,
            base_types_resolved,
            resolved_base_constructor_type,
            promised_type_of_promise,
            awaited_type_of_type,
            widened,
            iteration_types,
        } = self;
        sparse_memory_usage([
            type_parameter_default.memory_usage(),
            mapped_types.memory_usage(),
            mapped_name_type.memory_usage(),
            mapped_contains_error.memory_usage(),
            mapped_apparent_type.memory_usage(),
            intersection_apparent_type.memory_usage(),
            uniform_union_type.memory_usage(),
            conditional_true_type.memory_usage(),
            conditional_false_type.memory_usage(),
            conditional_inferred_true_type.memory_usage(),
            conditional_default_constraint.memory_usage(),
            conditional_constraint_of_distributive.memory_usage(),
            synthetic_type.memory_usage(),
            default_only_type.memory_usage(),
            resolved_index_type.memory_usage(),
            resolved_string_index_type.memory_usage(),
            simplified_for_reading.memory_usage(),
            simplified_for_writing.memory_usage(),
            unique_literal_filled_instantiation.memory_usage(),
            permissive_instantiation.memory_usage(),
            restrictive_instantiation.memory_usage(),
            cached_equivalent_base_type.memory_usage(),
            pattern.memory_usage(),
            literal_type.memory_usage(),
            array_fallback_signatures.memory_usage(),
            resolved_properties.memory_usage(),
            union_key_property.memory_usage(),
            resolved_reduced_type.memory_usage(),
            deferred_mapper.memory_usage(),
            declared_members.memory_usage(),
            resolved_base_types.memory_usage(),
            base_types_resolved.memory_usage(),
            resolved_base_constructor_type.memory_usage(),
            promised_type_of_promise.memory_usage(),
            awaited_type_of_type.memory_usage(),
            widened.memory_usage(),
            (
                iteration_types.len(),
                iteration_types.capacity()
                    * std::mem::size_of::<(
                        crate::iterate::IterationTypesKey,
                        crate::iterate::IterationTypesResult,
                    )>(),
            ),
        ])
    }
}

/// The getKeyPropertyName cache payload.
#[derive(Clone, Debug, Default)]
pub struct UnionKeyProperty {
    pub name: Option<tsc_types::EscapedName>,
    pub constituent_map: Option<rustc_hash::FxHashMap<TypeId, TypeId>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpeculativeLinksMarks {
    resolved_signatures: usize,
}

impl<K, T> PagedTable<K, T> {
    /// Record count and the bytes the table owns (memory accounting).
    fn memory_usage(&self) -> (usize, usize) {
        let pages = self.index.iter().filter(|page| page.is_some()).count() + self.far.len();
        let mut bytes = self.index.capacity() * std::mem::size_of::<Option<Box<[u16; PAGE_IDS]>>>()
            + pages * PAGE_IDS * std::mem::size_of::<u16>()
            + self.chunks.capacity() * std::mem::size_of::<Option<Box<[T; CHUNK_RECORDS]>>>()
            + self.region_lens.capacity() * std::mem::size_of::<u16>()
            + self.symbol_chunks.capacity()
                * std::mem::size_of::<Option<Box<[u32; SYMBOL_CHUNK_RECORDS]>>>()
            + self.symbol_lens.capacity() * std::mem::size_of::<u16>();
        bytes += self.chunks.iter().filter(|chunk| chunk.is_some()).count()
            * CHUNK_RECORDS
            * std::mem::size_of::<T>();
        bytes += self
            .symbol_chunks
            .iter()
            .filter(|chunk| chunk.is_some())
            .count()
            * SYMBOL_CHUNK_RECORDS
            * std::mem::size_of::<u32>();
        (self.len, bytes)
    }
}

impl LinksTables {
    /// Return the dense scalar buffers after a one-shot checker has handed
    /// off its owned result and no later pass will read its links.
    pub(crate) fn release_dense_record_buffers(&mut self) {
        const {
            assert!(!std::mem::needs_drop::<TypeLinks>());
            assert!(!std::mem::needs_drop::<SymbolLinks>());
        }
        drop(std::mem::take(&mut self.ty.records));
        drop(std::mem::take(&mut self.transient_symbols));
    }

    /// Return paged link storage only after the owning one-shot checker
    /// has published its final owned result. Cold fields stay in the state.
    pub(crate) fn release_paged_record_buffers(&mut self) {
        const {
            assert!(!std::mem::needs_drop::<NodeLinks>());
            assert!(!std::mem::needs_drop::<PersistentSymbolLinks>());
        }
        drop(std::mem::take(&mut self.node));
        self.recent_symbol_types.0.fill(None);
        drop(std::mem::take(&mut self.persistent_symbols));
    }

    /// The node, symbol and type link records and their sparse fields, by
    /// entries and bytes (memory accounting).
    pub(crate) fn memory_usage(&self) -> [(&'static str, usize, usize); 7] {
        let node = self.node.memory_usage();
        let persistent = self.persistent_symbols.memory_usage();
        // The transient and type tables are reserved up front; the untouched
        // tail is address space, so they count by length.
        let transient = (
            self.transient_symbols.len(),
            self.transient_symbols.len() * std::mem::size_of::<SymbolLinks>()
                + self.transient_declared_types.capacity()
                    * (std::mem::size_of::<(u32, ValueSlot<TypeId>)>() + 1)
                    * 8
                    / 7
                + self.transient_is_referenced.capacity()
                    * (std::mem::size_of::<(u32, tsc_types::SymbolFlags)>() + 1)
                    * 8
                    / 7,
        );
        let ty = self.ty.memory_usage();
        let node_cold = self.node_cold.memory_usage();
        let symbol_cold = self.symbol_cold.memory_usage();
        let type_cold = self.type_cold.memory_usage();
        [
            ("links: node (NodeLinks)", node.0, node.1),
            ("links: node sparse fields", node_cold.0, node_cold.1),
            (
                "links: persistent symbol",
                persistent.0,
                persistent.1 + std::mem::size_of_val(&*self.recent_symbol_types.0),
            ),
            (
                "links: transient symbol (SymbolLinks)",
                transient.0,
                transient.1,
            ),
            ("links: symbol sparse fields", symbol_cold.0, symbol_cold.1),
            ("links: type (TypeLinks)", ty.0, ty.1),
            (
                "links: type sparse fields",
                type_cold.0,
                type_cold.1
                    + std::mem::size_of_val(&*self.recent_mapped.0)
                    + std::mem::size_of_val(&*self.recent_intersection.0),
            ),
        ]
    }
}

impl LinksTables {
    /// Size the paged-table directories once from exclusive ID bounds.
    /// Arena IDs can contain gaps, so counts alone do not bound the keys.
    /// Index pages and fixed record chunks remain allocated on first use.
    pub(crate) fn with_id_bounds(node_end: usize, symbol_end: usize) -> Self {
        Self {
            node: PagedTable::with_id_bound(node_end),
            persistent_symbols: PagedTable::with_id_bound(symbol_end),
            ..Self::default()
        }
    }
}

/// A compiler-assigned dense identity usable as a paged-table key.
pub(crate) trait DenseKey: Copy {
    fn dense_index(self) -> usize;
}

impl DenseKey for NodeId {
    #[inline]
    fn dense_index(self) -> usize {
        self.index() as usize
    }
}

impl DenseKey for PersistentSymbol {
    #[inline]
    fn dense_index(self) -> usize {
        self.0.index() as usize
    }
}

impl DenseKey for TypeId {
    #[inline]
    fn dense_index(self) -> usize {
        self.index() as usize
    }
}

/// Ids per index page (a page is allocated when an id in its range first
/// gets a record). A checker that links only part of a large program touches
/// pages sparsely: on VS Code with eight checkers, 256-id pages take a
/// quarter less index memory than 1,024-id pages did.
const PAGE_SHIFT: usize = 8;
const PAGE_IDS: usize = 1 << PAGE_SHIFT;
const CHUNK_SHIFT: usize = 8;
const CHUNK_RECORDS: usize = 1 << CHUNK_SHIFT;
/// A region has at most 32,768 records, so its record slot + 1 fits u16.
/// Reserve a fixed stride of chunk headers per region; empty headers own no
/// record allocation, and lookup derives the stride directly from the id.
const REGION_SHIFT: usize = 15;
const REGION_CHUNK_SHIFT: usize = REGION_SHIFT - CHUNK_SHIFT;
const REGION_CHUNKS: usize = 1 << REGION_CHUNK_SHIFT;
/// Index entries 1..=REGION_RECORDS name a region's full records; the node
/// table's entries above them name its symbol-only records
/// (`REGION_RECORDS + 1 + position`), at most `REGION_SYMBOL_RECORDS` a
/// region (a u16 ends at 65,535).
const REGION_RECORDS: usize = 1 << REGION_SHIFT;
const REGION_SYMBOL_RECORDS: usize = u16::MAX as usize - REGION_RECORDS;
const SYMBOL_CHUNK_SHIFT: usize = 10;
const SYMBOL_CHUNK_RECORDS: usize = 1 << SYMBOL_CHUNK_SHIFT;
const REGION_SYMBOL_CHUNKS: usize = REGION_SYMBOL_RECORDS.div_ceil(SYMBOL_CHUNK_RECORDS);
/// Pages below this index (ids below 2^26) live in the direct vector; the
/// rare id far beyond the program's dense domain (a sentinel, or an enormous
/// program) takes the hashed far-page path instead of growing the vector to
/// reach it. VS Code's node ids reach 17 million and its symbols' dense
/// indices 34 million.
const DENSE_PAGES: usize = 1 << 18;

/// Links of a checker's own types, indexed by the nonzero word of a
/// TypeId, just like the types themselves. The unused first record saves
/// a subtraction on each probe. Unwritten records have tsc's unset fields.
#[derive(Debug, Default)]
struct DenseLinks<T> {
    records: Vec<T>,
}

impl<T: Default> DenseLinks<T> {
    #[inline]
    fn get(&self, id: TypeId) -> Option<&T> {
        self.records.get(id.position() as usize)
    }

    /// The record for `id`, grown on the first write past the end.
    #[inline]
    fn slot(&mut self, id: TypeId) -> &mut T {
        let index = id.position() as usize;
        // A record a push: a new type adds one, and a fill of a run goes
        // through a memset call even for one record.
        while self.records.len() <= index {
            self.records.push(T::default());
        }
        &mut self.records[index]
    }

    fn reserve(&mut self, additional: usize) {
        let first = self.records.is_empty() && additional != 0;
        self.records.reserve(additional + usize::from(first));
    }

    /// Records and their bytes (memory accounting). The vector is reserved
    /// up front and its untouched tail is address space, so it counts by
    /// length.
    fn memory_usage(&self) -> (usize, usize) {
        (
            self.records.len().saturating_sub(1),
            self.records.len() * std::mem::size_of::<T>(),
        )
    }
}

/// A node's record location in the checker that issued it. Records are never
/// removed or moved; growing either directory does not change this value.
/// The record's fields remain live and may be replaced or cleared.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct NodeLinksLocation(NonZeroU32);

impl NodeLinksLocation {
    fn from_position(position: usize) -> Self {
        // NodeId indices stop at u32::MAX - 1, so the final region has
        // one fewer key. Its last record position + 1 still fits a u32; it
        // stays below u32::MAX, which `IdentifierRoot` keeps for a read by
        // node (a full region of records at the end of the id range would
        // take it).
        let index = u32::try_from(position)
            .ok()
            .and_then(|position| position.checked_add(1))
            .filter(|&index| index != IdentifierRoot::BY_NODE)
            .and_then(NonZeroU32::new)
            .expect("a node record location fits a nonzero u32 below u32::MAX");
        Self(index)
    }
}

/// A flow query's identifier reference ([`crate::flow::FlowQuery`]): none
/// (0), its full record's location (below 2^31), the word of a record that
/// holds only its symbol (bit 31 set: the region and the word's position in
/// it), or a read by its node (`u32::MAX`: a location or word that does not
/// fit). Four bytes, as the location alone was.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct IdentifierRoot(u32);

impl IdentifierRoot {
    pub(crate) const NONE: Self = Self(0);
    const BY_NODE: u32 = u32::MAX;
    const WORD: u32 = 1 << 31;

    pub(crate) fn at(location: NodeLinksLocation) -> Self {
        let value = location.0.get();
        if value < Self::WORD {
            Self(value)
        } else {
            Self::by_node()
        }
    }

    /// A symbol-only record's word: its region and its position there.
    fn word(region: usize, position: usize) -> Self {
        debug_assert!(position < REGION_SYMBOL_RECORDS);
        match region
            .checked_mul(1 << REGION_SHIFT)
            .map(|base| base | position)
            .and_then(|word| u32::try_from(word).ok())
        {
            Some(word) if word < Self::WORD - 1 => Self(Self::WORD | word),
            _ => Self::by_node(),
        }
    }

    pub(crate) fn by_node() -> Self {
        Self(Self::BY_NODE)
    }

    pub(crate) fn is_some(self) -> bool {
        self.0 != 0
    }

    /// The full record's location, if the reference has one.
    pub(crate) fn location(self) -> Option<NodeLinksLocation> {
        if self.0 >= Self::WORD {
            return None;
        }
        NonZeroU32::new(self.0).map(NodeLinksLocation)
    }

    /// A symbol-only record's word (its region and position, packed), if
    /// the reference has one.
    pub(crate) fn symbol_word(self) -> Option<u32> {
        (self.0 >= Self::WORD && self.0 != Self::BY_NODE).then_some(self.0 & !Self::WORD)
    }
}

/// A node's links without its resolved symbol: the view of the readers that
/// never read the symbol ([`LinksTables::node_fields`]). A symbol-only record
/// has every other field unset, so it reads as the absent record here, and
/// these reads never touch the symbol chunks.
#[derive(Clone, Copy)]
pub(crate) struct NodeFields<'t>(&'t NodeLinks);

impl NodeFields<'_> {
    #[inline(always)]
    pub(crate) fn resolved_type(self) -> ValueSlot<TypeId> {
        self.0.resolved_type
    }

    #[inline(always)]
    pub(crate) fn resolved_signature(self) -> IdSlot<SignatureId> {
        self.0.resolved_signature
    }

    #[inline(always)]
    pub(crate) fn check_flags(self) -> tsc_types::NodeCheckFlags {
        self.0.check_flags
    }
}

/// Remembers the address of a node's links for one recursive query. Each
/// read sees the current fields. An unsuccessful read leaves the table alone.
pub(crate) struct NodeLinksCursor {
    node: NodeId,
    location: Option<NodeLinksLocation>,
}

impl NodeLinksCursor {
    pub(crate) fn new(node: NodeId) -> Self {
        Self {
            node,
            location: None,
        }
    }

    /// Read a completed type reference directly. A miss keeps the record
    /// location for the reads and writes of the unresolved reference.
    #[inline]
    pub(crate) fn probe_type_reference(links: &LinksTables, node: NodeId) -> Result<TypeId, Self> {
        perf::bump(PerfCounter::LinksNodeReads);
        let Some((position, record)) = links.node.get_with_position(node) else {
            perf::bump(PerfCounter::LinksNodeReadAbsent);
            return Err(Self::new(node));
        };
        if let Some(resolved) = record.resolved_type.resolved() {
            return Ok(resolved);
        }
        Err(Self {
            node,
            location: Some(NodeLinksLocation::from_position(position)),
        })
    }

    /// The cursor's node as the readers that never read its symbol see it
    /// ([`LinksTables::node_fields`]); a full record's location is kept.
    #[inline]
    pub(crate) fn fields<'t>(&mut self, links: &'t LinksTables) -> NodeFields<'t> {
        perf::bump(PerfCounter::LinksNodeReads);
        if let Some(location) = self.location {
            return NodeFields(links.located_node(self.node, location));
        }
        match links.node.get_with_position(self.node) {
            Some((position, record)) => {
                self.location = Some(NodeLinksLocation::from_position(position));
                NodeFields(record)
            }
            // Absent, or a symbol-only record (its other fields unset; it
            // moves when another field is written: no location is kept).
            None => {
                if perf::enabled() && links.node.has_no_record(self.node) {
                    perf::bump(PerfCounter::LinksNodeReadAbsent);
                }
                NodeFields(&links.absent_node)
            }
        }
    }

    /// The cursor's node's resolved symbol (unset when it has no record); a
    /// full record's location is kept.
    #[inline]
    pub(crate) fn symbol(&mut self, links: &LinksTables) -> ValueSlot<SymbolId> {
        perf::bump(PerfCounter::LinksNodeReads);
        if let Some(location) = self.location {
            return links.located_node(self.node, location).resolved_symbol;
        }
        match links.node.node_entry(self.node) {
            NodeEntry::Full(position, record) => {
                self.location = Some(NodeLinksLocation::from_position(position));
                record.resolved_symbol
            }
            NodeEntry::Symbol(_, _, resolved_symbol) => resolved_symbol,
            NodeEntry::Absent => {
                perf::bump(PerfCounter::LinksNodeReadAbsent);
                ValueSlot::default()
            }
        }
    }

    /// The whole record, for the tests (the checker reads through
    /// [`Self::fields`] and [`Self::symbol`]).
    #[cfg(test)]
    #[inline]
    pub(crate) fn read<R>(&mut self, links: &LinksTables, read: impl FnOnce(&NodeLinks) -> R) -> R {
        perf::bump(PerfCounter::LinksNodeReads);
        // One call of `read`, on the record the entry selects: the closure is
        // inlined once.
        let symbol_only;
        let record = match self.location {
            Some(location) => links.located_node(self.node, location),
            None => match links.node.node_entry(self.node) {
                NodeEntry::Full(position, record) => {
                    self.location = Some(NodeLinksLocation::from_position(position));
                    record
                }
                // A symbol-only record moves when another field is written:
                // its location is not kept.
                NodeEntry::Symbol(_, _, resolved_symbol) => {
                    symbol_only = NodeLinks {
                        resolved_symbol,
                        ..NodeLinks::default()
                    };
                    &symbol_only
                }
                NodeEntry::Absent => {
                    perf::bump(PerfCounter::LinksNodeReadAbsent);
                    &links.absent_node
                }
            },
        };
        read(record)
    }

    #[inline]
    fn slot<'t>(&mut self, nodes: &'t mut PagedTable<NodeId, NodeLinks>) -> &'t mut NodeLinks {
        let location = *self.location.get_or_insert_with(|| {
            NodeLinksLocation::from_position(nodes.full_position(self.node))
        });
        let position = (location.0.get() - 1) as usize;
        debug_assert_eq!(
            nodes.get_with_position(self.node).map(|(found, _)| found),
            Some(position)
        );
        nodes.get_mut_at_position(position)
    }

    pub(crate) fn set_type(&mut self, links: &mut LinksTables, value: LinkSlot<TypeId>) {
        LinksTables::write_value_slot(&mut self.slot(&mut links.node).resolved_type, value);
    }

    pub(crate) fn finish_type_reference(
        &mut self,
        links: &mut LinksTables,
        symbol: Option<SymbolId>,
        value: TypeId,
    ) {
        let links = self.slot(&mut links.node);
        note_resolving_transition(links.resolved_symbol.is_resolving(), false);
        note_resolving_transition(links.resolved_type.is_resolving(), false);
        links.resolved_symbol = symbol.map_or(LinkSlot::Vacant, LinkSlot::Resolved).into();
        links.resolved_type = LinkSlot::Resolved(value).into();
    }

    pub(crate) fn set_symbol(&mut self, links: &mut LinksTables, value: SymbolId) {
        if self.location.is_none() {
            // Written where the record lies: a new one holds only the symbol.
            links
                .node
                .write_symbol(self.node, LinkSlot::Resolved(value).into());
            return;
        }
        let slot = &mut self.slot(&mut links.node).resolved_symbol;
        match slot.get() {
            LinkSlot::Resolved(existing) if existing == value => {}
            // tsc assigns links.resolvedSymbol on every check of the access
            // (checkPropertyAccessExpressionOrQualifiedName), speculative
            // candidates included, and a completed resolution now persists
            // past its candidate: the re-check's symbol — a fresh transient
            // property over the same declaration, or the late twin —
            // overwrites it, last write wins as in tsc.
            LinkSlot::Resolved(_) => {
                *slot = LinkSlot::Resolved(value).into();
            }
            _ => {
                note_resolving_transition(slot.is_resolving(), false);
                *slot = LinkSlot::Resolved(value).into();
            }
        }
    }

    /// The first write at this depth saves the original slot. A recursive
    /// call can unwind the journal, so check the one-based index before
    /// using it for the second write.
    #[inline]
    pub(crate) fn set_call_signature(
        &mut self,
        links: &mut LinksTables,
        speculation_depth: u32,
        value: LinkSlot<SignatureId>,
        previous_entry: Option<NonZeroUsize>,
    ) -> Option<NonZeroUsize> {
        let journal = &mut links.speculative_resolved_signature_writes;
        let slot = &mut self.slot(&mut links.node).resolved_signature;
        let node = self.node;
        let entry = (speculation_depth != 0).then(|| {
            if let Some(index) = previous_entry {
                let matches =
                    |&(depth, written, _): &_| depth == speculation_depth && written == node;
                if journal.get(index.get() - 1).is_some_and(matches) {
                    debug_assert_eq!(journal.iter().position(matches), Some(index.get() - 1));
                    return index;
                }
            }
            Self::find_or_save_call_signature(journal, speculation_depth, node, slot.get())
        });
        match (slot.get(), &value) {
            (LinkSlot::Vacant, LinkSlot::Resolving)
            | (LinkSlot::Resolving, LinkSlot::Resolving)
            | (LinkSlot::Resolving, LinkSlot::Resolved(_))
            | (LinkSlot::Resolved(_), LinkSlot::Resolved(_)) => {
                note_resolving_transition(slot.is_resolving(), value.is_resolving());
                *slot = value.into();
            }
            _ => panic!("call resolvedSignature protocol violated: {slot:?} -> {value:?}"),
        }
        entry
    }

    /// The one-based index of the node's entry at this depth; a first write
    /// appends it with the slot's value before the write.
    #[inline(never)]
    fn find_or_save_call_signature(
        journal: &mut Vec<(u32, NodeId, LinkSlot<SignatureId>)>,
        speculation_depth: u32,
        node: NodeId,
        previous: LinkSlot<SignatureId>,
    ) -> NonZeroUsize {
        // Closing a nested trial removes its entries, so the current
        // depth can only be present at the end of the journal.
        let found = journal
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, (depth, _, _))| *depth == speculation_depth)
            .find(|(_, (_, written, _))| *written == node)
            .map(|(index, _)| index);
        debug_assert_eq!(
            found,
            journal
                .iter()
                .position(|&(depth, written, _)| depth == speculation_depth && written == node)
        );
        if let Some(index) = found {
            return NonZeroUsize::new(index + 1).expect("one-based journal index");
        }
        journal.push((speculation_depth, node, previous));
        NonZeroUsize::new(journal.len()).expect("just appended a journal entry")
    }

    pub(crate) fn swap_call_signature(
        &mut self,
        links: &mut LinksTables,
        value: LinkSlot<SignatureId>,
    ) -> LinkSlot<SignatureId> {
        // This is an explicitly scoped park/restore pair, not a cache
        // publication; its caller restores the returned slot even when
        // the checked argument returns Err.
        let slot = &mut self.slot(&mut links.node).resolved_signature;
        note_resolving_transition(slot.is_resolving(), value.is_resolving());
        slot.replace(value)
    }

    pub(crate) fn revert_call_signature(&mut self, links: &mut LinksTables) {
        let slot = &mut self.slot(&mut links.node).resolved_signature;
        if slot.is_resolving() {
            note_resolving_transition(true, false);
            *slot = LinkSlot::Vacant.into();
        }
    }

    pub(crate) fn restore_resolving_signature(&mut self, links: &mut LinksTables) {
        let slot = &mut self.slot(&mut links.node).resolved_signature;
        if !slot.is_resolving() {
            note_resolving_transition(false, true);
            *slot = LinkSlot::Resolving.into();
        }
    }

    pub(crate) fn clear_call_signature(&mut self, links: &mut LinksTables) {
        let slot = &mut self.slot(&mut links.node).resolved_signature;
        if slot.get() != LinkSlot::Vacant {
            note_resolving_transition(slot.is_resolving(), false);
            *slot = LinkSlot::Vacant.into();
        }
    }
}

/// Side table keyed by a dense compiler-assigned id.
///
/// tsrs-native: tsc hangs a links object directly off each node/symbol/type;
/// Rust keeps the arenas immutable and stores the links here. A lookup is two
/// indexed loads (an index page, then the record slab) with no hashing; index
/// pages are allocated on first use per id range, and records live in
/// fixed-size chunks that never move once written, so a growing table neither
/// rehashes nor copies the large records. Index entries are region-local:
/// each 32,768-id region has at most 32,768 records and 128 chunk slots.
/// There is no removal: links are monotone per checker, exactly like tsc's
/// per-object fields.
#[derive(Debug)]
pub(crate) struct PagedTable<K, T> {
    /// id → region-local record slot + 1 (0 = absent), per page of `PAGE_IDS` ids.
    index: Vec<Option<Box<[u16; PAGE_IDS]>>>,
    /// Pages at or beyond `DENSE_PAGES`.
    far: FxHashMap<usize, Box<[u16; PAGE_IDS]>>,
    /// Each region owns `REGION_CHUNKS` consecutive slots, initially empty.
    chunks: Vec<Option<Box<[T; CHUNK_RECORDS]>>>,
    /// Used only to allocate a new record, never to look up an existing one.
    region_lens: Vec<u16>,
    /// The node table's symbol-only records ([`NodeEntry::Symbol`]): a
    /// symbol's index + 1 (0 for none) in chunks, `REGION_SYMBOL_CHUNKS`
    /// slots a region, made with a region's first such record. Other tables
    /// leave them empty.
    symbol_chunks: Vec<Option<Box<[u32; SYMBOL_CHUNK_RECORDS]>>>,
    /// Used only to allocate a new symbol-only record.
    symbol_lens: Vec<u16>,
    len: usize,
    key: std::marker::PhantomData<K>,
}

impl<K, T> Default for PagedTable<K, T> {
    fn default() -> Self {
        Self {
            index: Vec::new(),
            far: FxHashMap::default(),
            chunks: Vec::new(),
            region_lens: Vec::new(),
            symbol_chunks: Vec::new(),
            symbol_lens: Vec::new(),
            len: 0,
            key: std::marker::PhantomData,
        }
    }
}

impl<K: DenseKey, T: Default> PagedTable<K, T> {
    fn with_id_bound(id_end: usize) -> Self {
        let mut table = Self::default();
        table.size_directories(id_end);
        table
    }

    /// Called once at checker startup. Also preserves the unbounded
    /// `LinksTables::default()` API: only a new index page beyond its
    /// current range can grow directories, never record creation.
    fn size_directories(&mut self, id_end: usize) {
        let regions = id_end.div_ceil(1 << REGION_SHIFT);
        self.region_lens.resize(regions, 0);
        self.chunks.resize_with(regions * REGION_CHUNKS, || None);
        self.index
            .resize_with(id_end.div_ceil(PAGE_IDS).min(DENSE_PAGES), || None);
    }

    #[inline]
    fn page(&self, page_index: usize) -> Option<&[u16; PAGE_IDS]> {
        if page_index < DENSE_PAGES {
            self.index.get(page_index)?.as_deref()
        } else {
            self.far_page(page_index)
        }
    }

    /// A page beyond the dense range: rare, so its hash lookup stays out of
    /// every inlined `get`.
    #[cold]
    #[inline(never)]
    fn far_page(&self, page_index: usize) -> Option<&[u16; PAGE_IDS]> {
        self.far.get(&page_index).map(|page| &**page)
    }

    #[inline]
    fn page_mut(&mut self, page_index: usize) -> &mut [u16; PAGE_IDS] {
        // Only dense pages grow `index`; existing slots use checked reads.
        if page_index < self.index.len() && self.index[page_index].is_some() {
            return self.index[page_index]
                .as_deref_mut()
                .expect("the existing page was just checked");
        }
        self.create_page(page_index)
    }

    #[cold]
    #[inline(never)]
    fn create_page(&mut self, page_index: usize) -> &mut [u16; PAGE_IDS] {
        if page_index < DENSE_PAGES {
            if page_index >= self.index.len() {
                self.size_directories((page_index + 1) << PAGE_SHIFT);
            }
            self.index[page_index].get_or_insert_with(|| Box::new([0; PAGE_IDS]))
        } else {
            if page_index >> (REGION_SHIFT - PAGE_SHIFT) >= self.region_lens.len() {
                self.size_directories((page_index + 1) << PAGE_SHIFT);
            }
            self.far
                .entry(page_index)
                .or_insert_with(|| Box::new([0; PAGE_IDS]))
        }
    }

    #[inline]
    pub(crate) fn get(&self, key: K) -> Option<&T> {
        let id = key.dense_index();
        self.get_from_page(id, self.page(id >> PAGE_SHIFT))
    }

    #[inline]
    fn get_from_page(&self, id: usize, page: Option<&[u16; PAGE_IDS]>) -> Option<&T> {
        // 0 (absent) wraps above every full record, as does a symbol-only
        // record's entry (only the node table has them; see `node_entry`).
        let slot = usize::from(page?[id & (PAGE_IDS - 1)].wrapping_sub(1));
        if slot >= REGION_RECORDS {
            return None;
        }
        let chunk = ((id >> REGION_SHIFT) << REGION_CHUNK_SHIFT) | (slot >> CHUNK_SHIFT);
        Some(
            &self.chunks[chunk]
                .as_ref()
                .expect("an indexed record has a chunk")[slot & (CHUNK_RECORDS - 1)],
        )
    }

    #[inline]
    fn get_with_position(&self, key: K) -> Option<(usize, &T)> {
        let id = key.dense_index();
        let entry = self.page(id >> PAGE_SHIFT)?[id & (PAGE_IDS - 1)];
        let slot = usize::from(entry.wrapping_sub(1));
        if slot >= REGION_RECORDS {
            return None;
        }
        let chunk = ((id >> REGION_SHIFT) << REGION_CHUNK_SHIFT) | (slot >> CHUNK_SHIFT);
        let position = (chunk << CHUNK_SHIFT) | (slot & (CHUNK_RECORDS - 1));
        Some((position, self.get_at_position(position)))
    }

    #[inline]
    fn get_at_position(&self, position: usize) -> &T {
        &self.chunks[position >> CHUNK_SHIFT]
            .as_ref()
            .expect("an indexed record has a chunk")[position & (CHUNK_RECORDS - 1)]
    }

    /// The record for `key`, created as `T::default()` on first use (the
    /// `entry(key).or_default()` protocol of the previous map).
    #[inline]
    pub(crate) fn slot(&mut self, key: K) -> &mut T {
        let position = self.slot_position(key);
        self.get_mut_at_position(position)
    }

    #[inline]
    fn slot_position(&mut self, key: K) -> usize {
        let id = key.dense_index();
        let page_index = id >> PAGE_SHIFT;
        let offset = id & (PAGE_IDS - 1);
        let mut entry = self.page_mut(page_index)[offset];
        debug_assert!(
            usize::from(entry) <= REGION_RECORDS,
            "a symbol-only record is written through the node table's own paths"
        );
        if entry == 0 {
            entry = self.create_record(id >> REGION_SHIFT);
            self.page_mut(page_index)[offset] = entry;
        }
        let slot = (entry - 1) as usize;
        let chunk = ((id >> REGION_SHIFT) << REGION_CHUNK_SHIFT) | (slot >> CHUNK_SHIFT);
        (chunk << CHUNK_SHIFT) | (slot & (CHUNK_RECORDS - 1))
    }

    #[inline]
    fn get_mut_at_position(&mut self, position: usize) -> &mut T {
        &mut self.chunks[position >> CHUNK_SHIFT]
            .as_mut()
            .expect("an indexed record has a chunk")[position & (CHUNK_RECORDS - 1)]
    }

    /// Allocate records independently within each region. The id determines
    /// the chunk-header base even for a hashed far page; only the page
    /// directory changes at `DENSE_PAGES`.
    #[inline]
    fn create_record(&mut self, region: usize) -> u16 {
        let slot = self.region_lens[region] as usize;
        debug_assert!(slot < (1 << REGION_SHIFT));
        if slot & (CHUNK_RECORDS - 1) == 0 {
            self.create_chunk((region << REGION_CHUNK_SHIFT) | (slot >> CHUNK_SHIFT));
        }
        let entry = (slot + 1) as u16;
        self.region_lens[region] = entry;
        self.len += 1;
        entry
    }

    #[cold]
    #[inline(never)]
    fn create_chunk(&mut self, chunk: usize) {
        debug_assert!(self.chunks[chunk].is_none());
        self.chunks[chunk] = Some(Box::new(std::array::from_fn(|_| T::default())));
    }
}

/// Where a node's links lie ([`PagedTable::node_entry`]).
enum NodeEntry<'t> {
    Absent,
    /// A full record and its position (a location may be kept: full records
    /// never move).
    Full(usize, &'t NodeLinks),
    /// A record that holds only a resolved symbol, in four bytes, with its
    /// region and position. It moves to the full pool when another field is
    /// written, and its word then says so ([`MOVED_SYMBOL_WORD`]).
    Symbol(usize, usize, ValueSlot<SymbolId>),
}

/// The word a symbol-only record leaves when it moves to the full pool: a
/// reader that kept the word's place reads the node's record instead. No
/// symbol takes it (a symbol that would is kept in a full record).
const MOVED_SYMBOL_WORD: u32 = u32::MAX;

/// A symbol-only record's word: the symbol's index + 1, or 0 for none.
#[inline]
fn symbol_word(value: ValueSlot<SymbolId>) -> u32 {
    value.resolved().map_or(0, |symbol| symbol.index() + 1)
}

#[inline]
fn symbol_of_word(word: u32) -> ValueSlot<SymbolId> {
    ValueSlot(word.checked_sub(1).map(SymbolId::new))
}

/// The node table: most linked nodes (an identifier's resolution) hold only
/// a symbol, kept in a four-byte record beside the sixteen-byte records of
/// the nodes that hold more.
impl PagedTable<NodeId, NodeLinks> {
    /// Always inlined: out of line, its three-word result went through
    /// memory on every read (a quarter of a billion cycles of VS Code at one
    /// thread), where the caller's match folds it away.
    #[inline(always)]
    fn node_entry(&self, node: NodeId) -> NodeEntry<'_> {
        let id = node.dense_index();
        let Some(page) = self.page(id >> PAGE_SHIFT) else {
            return NodeEntry::Absent;
        };
        let slot = usize::from(page[id & (PAGE_IDS - 1)].wrapping_sub(1));
        if slot < REGION_RECORDS {
            let position = ((id >> REGION_SHIFT) << REGION_SHIFT) | slot;
            return NodeEntry::Full(position, self.get_at_position(position));
        }
        if slot == usize::from(u16::MAX) {
            return NodeEntry::Absent;
        }
        let (region, position) = (id >> REGION_SHIFT, slot - REGION_RECORDS);
        NodeEntry::Symbol(
            region,
            position,
            symbol_of_word(*self.symbol_word(region, position)),
        )
    }

    /// `node`'s resolved symbol where its record lies, None when it has no
    /// record. The symbol-only records are tested first: most nodes that
    /// have a record hold only a symbol.
    #[inline(always)]
    fn resolved_symbol(&self, node: NodeId) -> Option<ValueSlot<SymbolId>> {
        let id = node.dense_index();
        let entry = usize::from(self.page(id >> PAGE_SHIFT)?[id & (PAGE_IDS - 1)]);
        if entry > REGION_RECORDS {
            return Some(symbol_of_word(
                *self.symbol_word(id >> REGION_SHIFT, entry - (REGION_RECORDS + 1)),
            ));
        }
        if entry == 0 {
            return None;
        }
        let position = ((id >> REGION_SHIFT) << REGION_SHIFT) | (entry - 1);
        Some(self.get_at_position(position).resolved_symbol)
    }

    /// Whether `node` has no record at all (what the absent reads count).
    fn has_no_record(&self, node: NodeId) -> bool {
        let id = node.dense_index();
        self.page(id >> PAGE_SHIFT)
            .is_none_or(|page| page[id & (PAGE_IDS - 1)] == 0)
    }

    #[inline(always)]
    fn symbol_word(&self, region: usize, position: usize) -> &u32 {
        &self.symbol_chunks[region * REGION_SYMBOL_CHUNKS + (position >> SYMBOL_CHUNK_SHIFT)]
            .as_ref()
            .expect("a symbol-only record has a chunk")[position & (SYMBOL_CHUNK_RECORDS - 1)]
    }

    #[inline]
    fn symbol_word_mut(&mut self, region: usize, position: usize) -> &mut u32 {
        &mut self.symbol_chunks[region * REGION_SYMBOL_CHUNKS + (position >> SYMBOL_CHUNK_SHIFT)]
            .as_mut()
            .expect("a symbol-only record has a chunk")[position & (SYMBOL_CHUNK_RECORDS - 1)]
    }

    /// The position of `node`'s full record: created, or made from its
    /// symbol-only record (the symbol kept; the four bytes stay unused).
    /// The existing record's position is found inline; a new record is made
    /// out of line.
    #[inline(always)]
    fn full_position(&mut self, node: NodeId) -> usize {
        let id = node.dense_index();
        let entry = self.page_mut(id >> PAGE_SHIFT)[id & (PAGE_IDS - 1)];
        let slot = usize::from(entry.wrapping_sub(1));
        if slot < REGION_RECORDS {
            return ((id >> REGION_SHIFT) << REGION_SHIFT) | slot;
        }
        self.new_full_position(id, entry)
    }

    /// A new full record for the node of dense index `id` whose entry is
    /// `entry`: absent, or a symbol-only record whose symbol it takes.
    #[inline(never)]
    fn new_full_position(&mut self, id: usize, entry: u16) -> usize {
        let (page_index, offset, region) =
            (id >> PAGE_SHIFT, id & (PAGE_IDS - 1), id >> REGION_SHIFT);
        let slot = usize::from(entry.wrapping_sub(1));
        let symbol = (entry != 0).then(|| self.take_symbol(region, slot - REGION_RECORDS));
        let full = self.create_record(region);
        self.page_mut(page_index)[offset] = full;
        let position = (region << REGION_SHIFT) | usize::from(full - 1);
        if let Some(symbol) = symbol {
            self.get_mut_at_position(position).resolved_symbol = symbol;
        }
        position
    }

    /// A symbol-only record's symbol as it moves to the full pool.
    #[cold]
    #[inline(never)]
    fn take_symbol(&mut self, region: usize, position: usize) -> ValueSlot<SymbolId> {
        self.len -= 1;
        symbol_of_word(std::mem::replace(
            self.symbol_word_mut(region, position),
            MOVED_SYMBOL_WORD,
        ))
    }

    #[inline]
    fn full_slot(&mut self, node: NodeId) -> &mut NodeLinks {
        let position = self.full_position(node);
        self.get_mut_at_position(position)
    }

    /// Write `node`'s resolved symbol where its record lies: a new record
    /// holds only the symbol (a full record once its region's symbol-only
    /// records run out), a symbol-only record is rewritten, a full record's
    /// field is set.
    #[inline]
    fn write_symbol(&mut self, node: NodeId, value: ValueSlot<SymbolId>) {
        let word = symbol_word(value);
        if word == MOVED_SYMBOL_WORD {
            // No symbol-only word may read as moved: this symbol is kept in
            // a full record.
            self.write_full_symbol(node, value);
            return;
        }
        let id = node.dense_index();
        let (page_index, offset, region) =
            (id >> PAGE_SHIFT, id & (PAGE_IDS - 1), id >> REGION_SHIFT);
        let entry = self.page_mut(page_index)[offset];
        let slot = usize::from(entry.wrapping_sub(1));
        if slot < REGION_RECORDS {
            self.get_mut_at_position((region << REGION_SHIFT) | slot)
                .resolved_symbol = value;
        } else if entry != 0 {
            *self.symbol_word_mut(region, slot - REGION_RECORDS) = word;
        } else if let Some(position) = self.create_symbol(region, word) {
            self.page_mut(page_index)[offset] = (REGION_RECORDS + 1 + position) as u16;
        } else {
            self.write_full_symbol(node, value);
        }
    }

    /// A symbol kept in a full record: one whose word would read as moved,
    /// or one in a region with no symbol-only record left.
    #[cold]
    #[inline(never)]
    fn write_full_symbol(&mut self, node: NodeId, value: ValueSlot<SymbolId>) {
        self.full_slot(node).resolved_symbol = value;
    }

    /// A new symbol-only record in `region` holding `word`; None when the
    /// region's symbol-only records are all taken. A region's directory and a
    /// chunk are made out of line.
    #[inline]
    fn create_symbol(&mut self, region: usize, word: u32) -> Option<usize> {
        if self.symbol_lens.len() <= region {
            self.add_symbol_regions(region);
        }
        let position = usize::from(self.symbol_lens[region]);
        if position == REGION_SYMBOL_RECORDS {
            return None;
        }
        let chunk = region * REGION_SYMBOL_CHUNKS + (position >> SYMBOL_CHUNK_SHIFT);
        if position & (SYMBOL_CHUNK_RECORDS - 1) == 0 {
            self.create_symbol_chunk(chunk);
        }
        self.symbol_chunks[chunk]
            .as_mut()
            .expect("a symbol-only record has a chunk")[position & (SYMBOL_CHUNK_RECORDS - 1)] =
            word;
        self.symbol_lens[region] += 1;
        self.len += 1;
        Some(position)
    }

    #[cold]
    #[inline(never)]
    fn add_symbol_regions(&mut self, region: usize) {
        self.symbol_lens.resize(region + 1, 0);
        self.symbol_chunks
            .resize_with((region + 1) * REGION_SYMBOL_CHUNKS, || None);
    }

    /// A region's positions are taken in order and never given back, so a
    /// chunk's first position makes it.
    #[cold]
    #[inline(never)]
    fn create_symbol_chunk(&mut self, chunk: usize) {
        debug_assert!(self.symbol_chunks[chunk].is_none());
        self.symbol_chunks[chunk] = Some(Box::new([0; SYMBOL_CHUNK_RECORDS]));
    }
}

/// The two property caches share a key. Their symbols can still differ
/// when an augmented lookup runs first or a partial property is found.
#[derive(Debug, Default)]
struct UnionProperties {
    augmented: Option<SymbolId>,
    plain: Option<SymbolId>,
}

#[derive(Debug, Default)]
pub struct LinksTables {
    /// Invalidates shortcuts that retained resolved member tables across a base-cycle reset or abort.
    pub(crate) members_reset_epoch: u64,
    /// A resolved slot can change by retraction or by replacing a temporary
    /// table. Either invalidates a retained MembersId during a property walk.
    pub(crate) members_change_epoch: u64,
    /// The final last-assignment positions of the symbols asked most
    /// recently ([`LastAssignmentFront`]).
    last_assignment_front: LastAssignmentFront,
    // Dense paged tables over compiler-assigned IDs (see PagedTable): no
    // hashing, no rehash, records never move. Their iteration order is not
    // observable. Keep the other cache and public field types unchanged.
    node: PagedTable<NodeId, NodeLinks>,
    /// The links of the binder's symbols (see [`PersistentSymbolLinks`]).
    persistent_symbols: PagedTable<PersistentSymbol, PersistentSymbolLinks>,
    recent_symbol_types: RecentSymbolTypes,
    /// The links of this checker's transient symbols, by their dense
    /// position: one bounds check and one load, no index pages. Every
    /// transient symbol gets links, so the table is dense; it grows on the
    /// first write past its end (an unwritten record reads as unset).
    transient_symbols: Vec<SymbolLinks>,
    /// The declared types and reference meanings of the few transient
    /// symbols that have one, by their dense position.
    transient_declared_types: FxHashMap<u32, ValueSlot<TypeId>>,
    transient_is_referenced: FxHashMap<u32, tsc_types::SymbolFlags>,
    /// A checker's type ids are dense from zero: a read is a bounds check
    /// and a load (see [`DenseLinks`]).
    ty: DenseLinks<TypeLinks>,
    // The fields few records set, one sparse map per field.
    node_cold: NodeLinksCold,
    symbol_cold: SymbolLinksCold,
    type_cold: TypeLinksCold,
    recent_mapped: RecentApparentTypes,
    recent_intersection: RecentApparentTypes,
    // Immutable default records answered by the borrowed `read_*` accessors
    // on a miss (tsc's "links object with no fields yet"). Built once with
    // the table so a miss never constructs and drops a full record; they are
    // never mutated (writes go through the maps' entries), so every reader
    // observes exactly `Default::default()`.
    absent_node: NodeLinks,
    absent_ty: TypeLinks,
    /// Trial-local resolvedSignature protocol writes. Nested call
    /// resolution needs its Resolving sentinel and failure stash while
    /// a candidate is checked. Both rejection and selection restore the
    /// entry state; the enclosing non-speculative call frame owns the
    /// permanent call-node publication.
    speculative_resolved_signature_writes: Vec<(u32, NodeId, LinkSlot<crate::state::SignatureId>)>,
    /// Successful property synthesis for unions and intersections.
    union_property_cache: HashMap<(TypeId, EscapedName), UnionProperties>,
    /// tsc type-alias links.instantiations (getDeclaredTypeOfTypeAlias
    /// 57417 seed + getTypeAliasInstantiation 60271), keyed by
    /// getTypeListId + getAliasId — a monotone cache like tsc's map.
    alias_instantiations: HashMap<(SymbolId, tsc_types::InstantiationKey), TypeId>,
    /// tsc ConditionalRoot.instantiations, keyed by the shared root
    /// object plus getTypeListId/getAliasId. Writes happen only after
    /// a complete result; a re-entrant outer evaluation may replace
    /// the inner complete result, matching Map.set.
    conditional_instantiations: ConditionalInstantiations,
}

/// A conditional root's instantiation key: tsc's `"C"` prefix of the
/// constraint face, then getTypeListId and getAliasId as one value.
type ConditionalInstantiationKey = (ConditionalRootId, bool, tsc_types::InstantiationKey);

/// The common case has only two identities and the constraint face. Keep
/// its entries at twelve bytes. A key has exactly one home, including
/// when seeding a new root or replacing an earlier result.
#[derive(Debug, Default)]
struct ConditionalInstantiations {
    plain: HashMap<(u32, tsc_types::TypeListId), TypeId>,
    full: HashMap<ConditionalInstantiationKey, TypeId>,
}

impl ConditionalInstantiations {
    #[inline]
    fn plain_key(
        (root, for_constraint, key): ConditionalInstantiationKey,
    ) -> Option<(u32, tsc_types::TypeListId)> {
        (key.alias_symbol.is_none()
            && key.alias_arguments.is_none()
            && !key.single_signature
            && root.index() < (1 << 31))
            .then_some((
                (root.index() << 1) | u32::from(for_constraint),
                key.arguments,
            ))
    }

    #[inline]
    fn get(&self, key: ConditionalInstantiationKey) -> Option<TypeId> {
        match Self::plain_key(key) {
            Some(plain) => self.plain.get(&plain),
            None => self.full.get(&key),
        }
        .copied()
    }

    fn insert(&mut self, key: ConditionalInstantiationKey, value: TypeId) {
        match Self::plain_key(key) {
            Some(plain) => self.plain.insert(plain, value),
            None => self.full.insert(key, value),
        };
    }
}

impl LinksTables {
    /// A node's resolved symbol and where a later read finds it: a full
    /// record's location, or a symbol-only record's word; None when the node
    /// has no record. Like `node`, this never creates a record.
    #[inline]
    pub(crate) fn node_symbol_with_location(
        &self,
        id: NodeId,
    ) -> Option<(IdentifierRoot, ValueSlot<SymbolId>)> {
        match self.node.node_entry(id) {
            NodeEntry::Full(position, record) => Some((
                IdentifierRoot::at(NodeLinksLocation::from_position(position)),
                record.resolved_symbol,
            )),
            NodeEntry::Symbol(region, position, symbol) => {
                Some((IdentifierRoot::word(region, position), symbol))
            }
            NodeEntry::Absent => None,
        }
    }

    /// A node's resolved symbol through its symbol-only record's word, as
    /// [`Self::node_resolved_symbol`] reads it: the word holds the current
    /// symbol until the record moves to the full pool, and then says so.
    #[inline]
    pub(crate) fn node_symbol_at_word(&self, id: NodeId, packed: u32) -> Option<SymbolId> {
        let packed = packed as usize;
        let word = *self
            .node
            .symbol_word(packed >> REGION_SHIFT, packed & ((1 << REGION_SHIFT) - 1));
        if word == MOVED_SYMBOL_WORD {
            return self.node_resolved_symbol(id);
        }
        debug_assert_eq!(
            symbol_of_word(word).resolved(),
            self.node_resolved_symbol(id)
        );
        symbol_of_word(word).resolved()
    }

    /// A node's resolved symbol where its record lies (the read counts
    /// nothing; its caller counts a cached read).
    #[inline]
    pub(crate) fn node_resolved_symbol(&self, id: NodeId) -> Option<SymbolId> {
        self.node
            .resolved_symbol(id)
            .and_then(|symbol| symbol.resolved())
    }

    /// The symbol of a flow query's identifier reference through its root:
    /// a symbol-only record's word first (most such references), then a
    /// full record's location, then by its node.
    #[inline]
    pub(crate) fn identifier_root_symbol(
        &self,
        id: NodeId,
        root: IdentifierRoot,
    ) -> Option<SymbolId> {
        debug_assert!(root.is_some());
        if let Some(word) = root.symbol_word() {
            return self.node_symbol_at_word(id, word);
        }
        match root.location() {
            Some(location) => self.located_node(id, location).resolved_symbol.resolved(),
            None => self.node_resolved_symbol(id),
        }
    }

    /// A node's resolved symbol slot (unset when it has no record): the
    /// readers of the symbol.
    #[inline]
    pub(crate) fn node_symbol(&self, id: NodeId) -> ValueSlot<SymbolId> {
        perf::bump(PerfCounter::LinksNodeReads);
        match self.node.resolved_symbol(id) {
            Some(symbol) => symbol,
            None => {
                perf::bump(PerfCounter::LinksNodeReadAbsent);
                ValueSlot::default()
            }
        }
    }

    /// A node's links as the readers that never read its symbol see them
    /// ([`NodeFields`]): a symbol-only record reads as the absent record.
    #[inline]
    pub(crate) fn node_fields(&self, id: NodeId) -> NodeFields<'_> {
        perf::bump(PerfCounter::LinksNodeReads);
        match self.node.get(id) {
            Some(record) => NodeFields(record),
            None => {
                if perf::enabled() && self.node.has_no_record(id) {
                    perf::bump(PerfCounter::LinksNodeReadAbsent);
                }
                NodeFields(&self.absent_node)
            }
        }
    }

    /// A location is checker-local, and its owner node is immutable for the
    /// query's lifetime. Read the current fields after any intervening calls.
    #[inline]
    pub(crate) fn located_node(&self, id: NodeId, location: NodeLinksLocation) -> &NodeLinks {
        let record = self.node.get_at_position((location.0.get() - 1) as usize);
        debug_assert!(self
            .node
            .get(id)
            .is_some_and(|expected| std::ptr::eq(expected, record)));
        record
    }

    /// tsrs-native: select an owned field result without cloning a whole
    /// links record. The borrow ends before the caller can mutate the checker
    /// again; public snapshot getters retain their owned-copy semantics.
    /// For the tests: the checker reads through [`Self::node_fields`] and
    /// [`Self::node_symbol`].
    #[cfg(test)]
    #[inline]
    pub(crate) fn read_node<R>(&self, id: NodeId, read: impl FnOnce(&NodeLinks) -> R) -> R {
        perf::bump(PerfCounter::LinksNodeReads);
        // One call of `read`, on the record the entry selects: the closure is
        // inlined once.
        let symbol_only;
        let record = match self.node.node_entry(id) {
            NodeEntry::Full(_, links) => links,
            NodeEntry::Symbol(_, _, resolved_symbol) => {
                symbol_only = NodeLinks {
                    resolved_symbol,
                    ..NodeLinks::default()
                };
                &symbol_only
            }
            NodeEntry::Absent => {
                perf::bump(PerfCounter::LinksNodeReadAbsent);
                &self.absent_node
            }
        };
        read(record)
    }

    /// Number of symbol records this table holds (trace evidence).
    pub(crate) fn symbol_len(&self) -> usize {
        self.persistent_symbols.len + self.transient_symbols.len()
    }

    /// Size the transient symbols' table for `additional` symbols up front,
    /// as their arena is (untouched capacity stays virtual).
    pub(crate) fn reserve_transient_symbols(&mut self, additional: usize) {
        self.transient_symbols.reserve(additional);
    }

    /// Size the type links' table for `additional` types up front, as the
    /// type table is.
    pub(crate) fn reserve_types(&mut self, additional: usize) {
        self.ty.reserve(additional);
    }

    /// tsrs-native: owned projection of an immutable symbol-links field.
    #[inline]
    pub(crate) fn read_symbol<R>(&self, id: SymbolId, read: impl FnOnce(&SymbolLinks) -> R) -> R {
        perf::bump(PerfCounter::LinksSymbolReads);
        read(&self.symbol(id))
    }

    /// Transient types have a direct index. Most persistent reads hit
    /// the recent set. Keep the page walk outside both of these paths.
    #[inline(always)]
    pub(crate) fn lookup_symbol_type(&mut self, symbol: SymbolId) -> SymbolTypeLookup {
        perf::bump(PerfCounter::LinksSymbolReads);
        if let Some(index) = transient_index(symbol) {
            return SymbolTypeLookup::Common(
                self.transient_symbols
                    .get(index)
                    .and_then(|links| links.type_of_symbol.resolved()),
            );
        }
        let slot = RecentSymbolTypes::slot(symbol);
        if let Some((tag, ty)) = self.recent_symbol_types.0[slot] {
            if tag == symbol {
                debug_assert_eq!(
                    self.persistent_symbols
                        .get(PersistentSymbol(symbol))
                        .and_then(|links| links.type_of_symbol.resolved()),
                    Some(ty)
                );
                return SymbolTypeLookup::Common(Some(ty));
            }
        }
        self.lookup_paged_symbol_type(symbol)
    }

    #[inline(never)]
    fn lookup_paged_symbol_type(&mut self, symbol: SymbolId) -> SymbolTypeLookup {
        let id = PersistentSymbol(symbol).dense_index();
        let page_index = id >> PAGE_SHIFT;
        if page_index >= DENSE_PAGES {
            return SymbolTypeLookup::Far;
        }
        let table = &self.persistent_symbols;
        let page = table.index.get(page_index).and_then(Option::as_deref);
        let ty = table
            .get_from_page(id, page)
            .and_then(|links| links.type_of_symbol.resolved());
        if let Some(ty) = ty {
            let slot = RecentSymbolTypes::slot(symbol);
            self.recent_symbol_types.0[slot] = Some((symbol, ty));
        }
        SymbolTypeLookup::Common(ty)
    }

    /// Check flags exist only on transient symbols. Selecting them directly
    /// lets a persistent symbol return its default without reading its type
    /// cache through the paged symbol table.
    #[inline(always)]
    pub(crate) fn read_symbol_check_flags(&self, id: SymbolId) -> tsc_types::CheckFlags {
        perf::bump(PerfCounter::LinksSymbolReads);
        self.transient_symbol(id)
            .map_or_else(tsc_types::CheckFlags::default, |links| links.check_flags)
    }

    /// Persistent declarations have no instantiation fields. A transient
    /// source supplies them from its own record when it has one.
    #[inline]
    pub(crate) fn transient_symbol(&self, id: SymbolId) -> Option<&SymbolLinks> {
        transient_index(id).and_then(|index| self.transient_symbols.get(index))
    }

    /// tsrs-native: owned projection of an immutable type-links field.
    #[inline]
    pub(crate) fn read_ty<R>(&self, id: TypeId, read: impl FnOnce(&TypeLinks) -> R) -> R {
        perf::bump(PerfCounter::LinksTypeReads);
        match self.ty.get(id) {
            Some(links) => read(links),
            None => {
                perf::bump(PerfCounter::LinksTypeReadAbsent);
                read(&self.absent_ty)
            }
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function. The record by
    /// reference (the default record when none was written): readers copy
    /// the fields they need rather than the whole record and its cold box.
    pub fn node(&self, id: NodeId) -> NodeLinks {
        match self.node.node_entry(id) {
            NodeEntry::Full(_, links) => links.clone(),
            NodeEntry::Symbol(_, _, resolved_symbol) => NodeLinks {
                resolved_symbol,
                ..NodeLinks::default()
            },
            NodeEntry::Absent => NodeLinks::default(),
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function. A copy of the record
    /// (all unset when none was written): a persistent symbol's has unset
    /// transient-only fields.
    #[inline]
    pub fn symbol(&self, id: SymbolId) -> SymbolLinks {
        match transient_index(id) {
            Some(index) => self
                .transient_symbols
                .get(index)
                .copied()
                .unwrap_or_default(),
            None => match self.persistent_symbols.get(PersistentSymbol(id)) {
                Some(links) => SymbolLinks {
                    type_of_symbol: links.type_of_symbol,
                    ..SymbolLinks::default()
                },
                None => SymbolLinks::default(),
            },
        }
    }

    /// tsc `links.declaredType` of any symbol, once resolved.
    #[inline]
    pub(crate) fn symbol_declared_type(&self, id: SymbolId) -> Option<TypeId> {
        perf::bump(PerfCounter::LinksSymbolReads);
        match transient_index(id) {
            Some(index) => self
                .transient_declared_types
                .get(&(index as u32))
                .and_then(|slot| slot.resolved()),
            None => self
                .persistent_symbols
                .get(PersistentSymbol(id))
                .and_then(|links| links.declared_type.resolved()),
        }
    }

    /// tsc `symbol.isReferenced` of any symbol.
    #[inline]
    pub(crate) fn symbol_is_referenced(&self, id: SymbolId) -> tsc_types::SymbolFlags {
        perf::bump(PerfCounter::LinksSymbolReads);
        match transient_index(id) {
            Some(index) => self
                .transient_is_referenced
                .get(&(index as u32))
                .copied()
                .unwrap_or_default(),
            None => self
                .persistent_symbols
                .get(PersistentSymbol(id))
                .map_or_else(Default::default, |links| links.is_referenced),
        }
    }

    /// The record of a transient symbol, for its transient-only fields,
    /// grown on the first write past the table's end.
    #[inline]
    fn transient_symbol_mut(&mut self, id: SymbolId) -> &mut SymbolLinks {
        let Some(index) = transient_index(id) else {
            panic!(
                "check flags, target, mapper and name type belong to transient symbols, not {id:?}"
            )
        };
        // A record a push, as the type links grow.
        while self.transient_symbols.len() <= index {
            self.transient_symbols.push(SymbolLinks::default());
        }
        &mut self.transient_symbols[index]
    }

    /// `links.declaredType` of any symbol, for writing.
    #[inline]
    fn symbol_declared_type_mut(&mut self, id: SymbolId) -> &mut ValueSlot<TypeId> {
        if let Some(index) = transient_index(id) {
            // The record exists for every written transient symbol, as before
            // these fields left it (the trace counts records).
            self.transient_symbol_mut(id);
            self.transient_declared_types
                .entry(index as u32)
                .or_default()
        } else {
            &mut self
                .persistent_symbols
                .slot(PersistentSymbol(id))
                .declared_type
        }
    }

    /// Apply a single slot write. A later lookup can use the resolved
    /// value immediately, even on the first read after publication.
    #[inline]
    fn update_symbol_type(&mut self, id: SymbolId, write: impl FnOnce(&mut ValueSlot<TypeId>)) {
        if transient_index(id).is_some() {
            write(&mut self.transient_symbol_mut(id).type_of_symbol);
            return;
        }
        let slot = &mut self
            .persistent_symbols
            .slot(PersistentSymbol(id))
            .type_of_symbol;
        write(slot);
        // Far ids have a distinct lookup result, even when resolved.
        if (id.index() as usize) < DENSE_PAGES * PAGE_IDS {
            self.recent_symbol_types.0[RecentSymbolTypes::slot(id)] =
                slot.resolved().map(|ty| (id, ty));
        }
    }

    /// `symbol.isReferenced` of any symbol, for writing.
    #[inline]
    fn symbol_is_referenced_mut(&mut self, id: SymbolId) -> &mut tsc_types::SymbolFlags {
        if let Some(index) = transient_index(id) {
            self.transient_symbol_mut(id);
            self.transient_is_referenced
                .entry(index as u32)
                .or_default()
        } else {
            &mut self
                .persistent_symbols
                .slot(PersistentSymbol(id))
                .is_referenced
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function. By reference, as
    /// [`LinksTables::node`].
    pub fn ty(&self, id: TypeId) -> &TypeLinks {
        self.ty.get(id).unwrap_or(&self.absent_ty)
    }

    /// The NodeLinks fields few nodes set: `node_cold().field.get(id)`.
    pub fn node_cold(&self) -> &NodeLinksCold {
        &self.node_cold
    }

    /// The SymbolLinks fields few symbols set: `symbol_cold().field.get(id)`.
    pub fn symbol_cold(&self) -> &SymbolLinksCold {
        &self.symbol_cold
    }

    /// The TypeLinks fields few types set: `type_cold().field.get(id)`.
    pub fn type_cold(&self) -> &TypeLinksCold {
        &self.type_cold
    }

    /// tsrs-native: read the immutable-root conditional instantiation cache.
    pub fn conditional_instantiation(
        &self,
        root: ConditionalRootId,
        for_constraint: bool,
        key: tsc_types::InstantiationKey,
    ) -> Option<TypeId> {
        self.conditional_instantiations
            .get((root, for_constraint, key))
    }

    /// tsrs-native: read the generic-alias instantiation cache.
    pub fn alias_instantiation(
        &self,
        symbol: SymbolId,
        key: tsc_types::InstantiationKey,
    ) -> Option<TypeId> {
        self.alias_instantiations.get(&(symbol, key)).copied()
    }

    /// tsrs-native: publish a generic-alias instantiation within the
    /// current cache transaction.
    pub fn set_alias_instantiation(
        &mut self,
        _speculation_depth: u32,
        symbol: SymbolId,
        key: tsc_types::InstantiationKey,
        value: TypeId,
    ) {
        let cache_key = (symbol, key);
        self.alias_instantiations.insert(cache_key, value);
    }

    /// tsrs-native: publish a conditional-root instantiation within the
    /// current cache transaction.
    pub fn set_conditional_instantiation(
        &mut self,
        _speculation_depth: u32,
        root: ConditionalRootId,
        for_constraint: bool,
        key: tsc_types::InstantiationKey,
        value: TypeId,
    ) {
        let cache_key = (root, for_constraint, key);
        self.conditional_instantiations.insert(cache_key, value);
    }

    /// tsrs-native: initialize the cache owned by a freshly allocated
    /// conditional root. The root and its seed entry form one semantic
    /// object, so construction is safe inside a candidate transaction.
    pub fn set_fresh_conditional_instantiation(
        &mut self,
        root: ConditionalRootId,
        key: tsc_types::InstantiationKey,
        value: TypeId,
    ) {
        self.conditional_instantiations
            .insert((root, false, key), value);
    }

    fn write_slot<T: Clone + std::fmt::Debug>(slot: &mut LinkSlot<T>, next: LinkSlot<T>) {
        match (&*slot, &next) {
            (LinkSlot::Vacant, _) | (LinkSlot::Resolving, LinkSlot::Resolved(_)) => {
                match (&*slot, &next) {
                    (LinkSlot::Vacant, LinkSlot::Resolving) => {
                        perf::bump(PerfCounter::LinksSlotResolvingStarted)
                    }
                    (LinkSlot::Resolving, LinkSlot::Resolved(_)) => {
                        perf::bump(PerfCounter::LinksSlotResolvedFromResolving)
                    }
                    (LinkSlot::Vacant, LinkSlot::Resolved(_)) => {
                        perf::bump(PerfCounter::LinksSlotResolvedDirect)
                    }
                    _ => {}
                }
                note_resolving_transition(slot.is_resolving(), next.is_resolving());
                *slot = next;
            }
            (LinkSlot::Resolved(_), LinkSlot::Resolving)
            | (LinkSlot::Resolving, LinkSlot::Resolving) => {
                // A resolved cache is never reopened, and a re-entrant
                // start keeps the sentinel already in place.
            }
            _ => {
                // A trial may compute a cache twice before its first result
                // is observed; the later write wins, as tsc's plain property
                // assignment does.
                note_resolving_transition(slot.is_resolving(), next.is_resolving());
                *slot = next;
            }
        }
    }

    /// [`Self::write_slot`] for a packed slot.
    fn write_id_slot<T: SlotId + std::fmt::Debug>(slot: &mut IdSlot<T>, next: LinkSlot<T>) {
        let mut value = slot.get();
        Self::write_slot(&mut value, next);
        *slot = value.into();
    }

    /// The existing publication protocol for a value-only identity field.
    fn write_value_slot<T: SlotId + std::fmt::Debug>(slot: &mut ValueSlot<T>, next: LinkSlot<T>) {
        let mut value = slot.get();
        Self::write_slot(&mut value, next);
        *slot = value.into();
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_resolved_type(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: LinkSlot<TypeId>,
    ) {
        NodeLinksCursor::new(id).set_type(self, value)
    }

    /// getTypeFromTypeReference's tail assignments (60587-60588) are
    /// UNGUARDED in tsc: the resolvingDefaultType recursion
    /// (getResolvedTypeParameterDefault 59043) can re-enter the SAME
    /// reference node mid-computation, so the inner call caches first
    /// and the outer assignment overwrites it — the node's final
    /// resolved type/symbol is the OUTER result. One of the two
    /// write-twice sites the memo discipline sanctions (the other:
    /// overwrite_symbol_type_for_binding_element); both slots move
    /// together.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn overwrite_type_reference_resolution(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        symbol: Option<SymbolId>,
        value: TypeId,
    ) {
        NodeLinksCursor::new(id).finish_type_reference(self, symbol, value)
    }

    /// getTypeFromJSDocValueReference's resolvedJSDocType assignment
    /// is guarded only before computation. Re-entrant evaluation may
    /// therefore publish an inner result before the outer assignment;
    /// tsc's final write wins.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn overwrite_node_resolved_jsdoc_type(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: TypeId,
    ) {
        let cache = &mut self.node_cold.resolved_jsdoc_type;
        let previous = cache.replace(id, LinkSlot::Resolved(value));
        note_resolving_transition(previous.is_resolving(), false);
    }

    /// getTypeFromImportTypeNode's resolvedSymbol writes are UNGUARDED
    /// in tsc: the qualifier walk stamps each link's symbol on the
    /// link and its parent (62864-62865) — for a one-deep chain the
    /// parent IS the import-type node — and resolveImportSymbolType
    /// (62883) then overwrites the node with the resolveSymbol'd face;
    /// the final write wins. Self-referential aliases can also
    /// re-enter the node mid-computation (the
    /// overwrite_type_reference_resolution recursion class). The
    /// import-type sanctioned overwrite pair, symbol half.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn overwrite_import_type_resolved_symbol(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: SymbolId,
    ) {
        let links = self.node.full_slot(id);
        note_resolving_transition(links.resolved_symbol.is_resolving(), false);
        links.resolved_symbol = LinkSlot::Resolved(value).into();
    }

    /// The import-type sanctioned overwrite pair, type half (see
    /// overwrite_import_type_resolved_symbol; tsc 62828/62834/62862/
    /// 62868-62877 all assign links.resolvedType unguarded).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn overwrite_import_type_resolved_type(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: TypeId,
    ) {
        let links = self.node.full_slot(id);
        note_resolving_transition(links.resolved_type.is_resolving(), false);
        links.resolved_type = LinkSlot::Resolved(value).into();
    }

    /// tsc-port: assignBindingElementTypes @6.0.3 (the unguarded write)
    /// tsc-hash: af5b07d61441384b942c4e0e5a478d8fdcf25921dff2daae68e0ff34ba6d11a3
    /// tsc-span: _tsc.js:78451-78467
    ///
    /// The per-element write is UNGUARDED in tsc: computing
    /// getBindingElementTypeFromParentType can force getTypeOfSymbol
    /// on the SAME element's symbol (a circular reference through the
    /// pattern — e.g. late-bound member resolution reaching back into
    /// the declaration), which caches the circularity scar; the outer
    /// assignment then REPAIRS it with the real binding-element type.
    /// The outer result must win — the second sanctioned write-twice
    /// site (see overwrite_type_reference_resolution).
    pub fn overwrite_symbol_type_for_binding_element(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: TypeId,
    ) {
        self.update_symbol_type(id, |slot| {
            note_resolving_transition(slot.is_resolving(), false);
            *slot = LinkSlot::Resolved(value).into();
        });
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_context_free_type(&mut self, id: NodeId, value: LinkSlot<TypeId>) {
        // A context-free expression type is a reproducible lazy memo.
        // Its callers retain and return the computed type, so rejected
        // candidates need not publish it to the shared node.
        self.node_cold.context_free_type.write(id, value);
    }

    /// tsrs-native: the links-slot setter behind
    /// `links.parameterInitializerContainsUndefined ??= ...` (71615) —
    /// a compute-once ?? write (the caller checks is_none first, like
    /// tsc's ??=).
    pub fn set_node_parameter_initializer_contains_undefined(&mut self, id: NodeId, value: bool) {
        // The value is derived from checking the initializer and therefore
        // belongs to the candidate transaction when overload resolution is
        // speculative.  Do not publish it from that path; the caller keeps
        // the computed result for the current check and the committed path
        // will populate the cache if it is still needed.
        self.node_cold
            .parameter_initializer_contains_undefined
            .set(id, Some(value));
    }

    /// `links.spreadIndices ??= getSpreadIndices(...)` (73520) — a
    /// compute-once ?? write, not a LinkSlot (both `None` halves are
    /// meaningful values).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_spread_indices(&mut self, id: NodeId, value: SpreadIndices) {
        let slot = self.node_cold.spread_indices.slot(id);
        if slot.is_none() {
            *slot = Some(value);
        }
    }

    /// `links.jsxFlags |= …` (getIntrinsicTagSymbol 74540/74545) — an
    /// accumulating flags word; re-entry ORs the same bits.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn add_node_jsx_flags(&mut self, id: NodeId, value: tsc_types::JsxFlags) {
        *self.node_cold.jsx_flags.slot(id) |= value;
    }

    /// `links.resolvedJsxElementAttributesType = …` (74731) —
    /// compute-once; a rewrite is a protocol bug.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_resolved_jsx_element_attributes_type(&mut self, id: NodeId, value: TypeId) {
        let slot = self.node_cold.resolved_jsx_element_attributes_type.slot(id);
        match slot {
            None => *slot = Some(value),
            Some(existing) if *existing == value => {}
            _ => panic!("resolvedJsxElementAttributesType rewritten: {slot:?} -> {value:?}"),
        }
    }

    /// `sourceFileLinks.jsxFragmentType = …` (getJSXFragmentType
    /// 77377-77395) — compute-once per source file.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_jsx_fragment_type(
        &mut self,
        speculation_depth: u32,
        id: NodeId,
        value: TypeId,
    ) {
        // Compute-once per source file in any check mode; the value does not
        // depend on the candidate (the rewrite check below still holds).
        let _ = speculation_depth;
        let slot = self.node_cold.jsx_fragment_type.slot(id);
        match slot {
            None => *slot = Some(value),
            Some(existing) if *existing == value => {}
            _ => panic!("jsxFragmentType rewritten: {slot:?} -> {value:?}"),
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_resolved_signature(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: LinkSlot<SignatureId>,
    ) {
        Self::write_id_slot(&mut self.node.full_slot(id).resolved_signature, value);
    }

    /// getResolvedSignature's cache protocol (77491-77508) on CALL-LIKE
    /// nodes — the same NodeLinks field getSignatureFromDeclaration
    /// uses (disjoint node kinds, mirroring tsc). Unlike the write-once
    /// declaration path, the call protocol REWRITES: the resolving
    /// sentinel transitions to the result, resolveCall's failure stash
    /// (76630) precedes getResolvedSignature's own tail write with the
    /// SAME value, and a re-entrant resolution's concrete write feeds
    /// the outer early return (76621-76625). Tolerated transitions:
    /// Vacant→Resolving, Resolving→Resolving (re-entrant sentinel
    /// write), Resolving→Resolved, and Resolved→Resolved — INCLUDING
    /// a different value: tsc's tail write is a plain assignment
    /// (77505 `links.resolvedSignature = result`), and a re-entrant
    /// resolution (declaration-site body driving demanding the same
    /// call mid-flight, live since 5.8b) can pick a different
    /// overload than the outer frame; the OUTER (last) write wins,
    /// exactly like tsc.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_resolved_signature_call_protocol(
        &mut self,
        speculation_depth: u32,
        id: NodeId,
        value: LinkSlot<SignatureId>,
    ) {
        NodeLinksCursor::new(id).set_call_signature(self, speculation_depth, value, None);
    }

    /// getContextuallyTypedParameterType's IIFE stash (72708-72712):
    /// tsc parks anySignature on the IIFE while checking the argument
    /// (so re-entrant getResolvedSignature reads short-circuit), then
    /// restores the prior value. A RAW swap — the ONLY writer allowed
    /// to take the slot back to Vacant (restoring a previously-vacant
    /// slot); both directions bypass the call-protocol transitions.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn swap_node_resolved_signature_iife(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: LinkSlot<SignatureId>,
    ) -> LinkSlot<SignatureId> {
        NodeLinksCursor::new(id).swap_call_signature(self, value)
    }

    /// Err-unwind twin for the call protocol: tsc cannot fail inside
    /// resolveSignature, so a CheckAbort unwind that left the
    /// sentinel must revert to Vacant — a later query re-resolves and
    /// fails identically instead of observing a phantom mid-flight
    /// sentinel. Only the frame that WROTE the sentinel reverts
    /// (Resolved stashes stay — they are real memos).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn revert_node_resolved_signature_call(&mut self, id: NodeId) {
        NodeLinksCursor::new(id).revert_call_signature(self)
    }

    /// tsrs-native: the RE-ENTRANT-frame arm of tsc 77505's `: cached`
    /// exit write (M4-review F7). A getResolvedSignature frame that
    /// entered over an outer frame's Resolving sentinel (cached ===
    /// resolvingSignature) restores THAT sentinel on every
    /// non-memoizing exit — mid-fixpoint completion, or the port's Err
    /// unwind — clobbering any stash an inner resolution parked in
    /// between, exactly as tsc's unconditional assignment writes
    /// `cached` back. Without this, an inner failure stash survives
    /// over the outer frame's sentinel and the outer frame's
    /// Resolving-gated Err revert can no longer see it (the F7 leak).
    pub fn restore_node_resolved_signature_call_resolving(&mut self, id: NodeId) {
        NodeLinksCursor::new(id).restore_resolving_signature(self)
    }

    /// tsrs-native: the mid-fixpoint twin of tsc 77505's `: cached`
    /// exit write (getResolvedSignature's guard-fail arm) — tsc
    /// expresses it as one unconditional slot assignment; the typed
    /// LinkSlot protocol needs an explicit clear. A signature resolved
    /// while a flow loop fixpoint is in progress must leave NO memo
    /// behind — INCLUDING resolveCall's overload-failure stash
    /// (76629), which tsc's exit write clobbers back to `cached` in
    /// exactly this case. Clears Resolving AND Resolved back to
    /// Vacant (M5 6.3; the FP class it kills: a failure-stash
    /// poisoning the later statement-path check into skipping
    /// argument checking).
    pub fn clear_node_resolved_signature_call(&mut self, id: NodeId) {
        NodeLinksCursor::new(id).clear_call_signature(self)
    }

    /// tsrs-native: capture the call-cache journal position at a
    /// speculation boundary.
    pub fn speculative_resolved_signature_mark(&self) -> usize {
        self.speculative_resolved_signature_writes.len()
    }

    /// tsrs-native: capture every LinksTables speculation journal mark.
    pub(crate) fn speculative_marks(&self) -> SpeculativeLinksMarks {
        SpeculativeLinksMarks {
            resolved_signatures: self.speculative_resolved_signature_mark(),
        }
    }

    /// tsrs-native: commit one selected overload-candidate transaction.
    ///
    /// Close the remaining call-resolution journal
    /// through the same restore walker used on rollback.
    pub(crate) fn commit_speculative_writes(
        &mut self,
        marks: SpeculativeLinksMarks,
        _parent_depth: u32,
    ) {
        self.restore_speculative_writes(marks);
    }

    /// tsrs-native: restore every LinksTables journal to its marks.
    pub(crate) fn restore_speculative_writes(&mut self, marks: SpeculativeLinksMarks) {
        self.restore_speculative_resolved_signatures(marks.resolved_signatures);
    }

    /// tsrs-native: speculation-transaction unwind for call caches.
    ///
    /// Restore trial-local call-resolution slots to their transaction
    /// entry values. This runs on commit as well as rollback: a
    /// successful candidate may use the temporary sentinel/stash, but
    /// permanent node caches are populated only outside speculation.
    pub fn restore_speculative_resolved_signatures(&mut self, mark: usize) {
        while self.speculative_resolved_signature_writes.len() > mark {
            let (_, node, previous) = self
                .speculative_resolved_signature_writes
                .pop()
                .expect("length checked");
            let slot = &mut self.node.full_slot(node).resolved_signature;
            if slot.is_resolving() {
                note_resolving_transition(true, previous.is_resolving());
                *slot = previous.into();
            }
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_variances(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: LinkSlot<crate::state::SharedList<tsc_types::VarianceFlags>>,
    ) {
        Self::write_slot(self.symbol_cold.variances.slot(id), value);
    }

    /// Err-unwind twin for the variances slot: tsc cannot fail inside
    /// getVariancesWorker, so a measurement cut short by CheckAbort
    /// must leave the slot re-queryable — the empty marker a circular
    /// request left behind goes back to Vacant.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn clear_symbol_variances(&mut self, id: SymbolId) {
        self.symbol_cold.variances.clear(id);
    }

    /// `nodeLinks.flags |= bits` — the NodeCheckFlags word accumulates
    /// (checkSourceFileWorker 87057 `links.flags |= NodeCheckFlags.TypeChecked`
    /// is the first writer).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn or_node_check_flags(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        bits: tsc_types::NodeCheckFlags,
    ) {
        let links = self.node.full_slot(id);
        links.check_flags =
            tsc_types::NodeCheckFlags::from_bits(links.check_flags.bits() | bits.bits());
    }

    /// `links.calculatedFlags |= bits` (calculateNodeCheckFlagWorker, e.g. 88170).
    /// Emit-time bookkeeping outside speculation; never reverted.
    /// tsrs-native: links storage primitive for calculateNodeCheckFlagWorker's
    /// `calculatedFlags |=` sites (88170/88179/88187/88199/88201/88213); current prose
    /// cites 88132, which is the noCheck guard: fix it
    pub fn or_calculated_flags(&mut self, id: NodeId, bits: tsc_types::NodeCheckFlags) {
        let flags = self.node_cold.calculated_flags.slot(id);
        *flags = tsc_types::NodeCheckFlags::from_bits(flags.bits() | bits.bits());
    }

    /// `links.isVisible = value` — the declaration-emit visibility slot is
    /// monotone rather than write-once because late alias discovery paints a
    /// previously memoized `false` declaration `true`. Once true, later memo
    /// attempts cannot make it invisible again.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub(crate) fn set_node_is_visible(&mut self, speculation_depth: u32, id: NodeId, value: bool) {
        debug_assert_eq!(
            speculation_depth, 0,
            "NodeLinks.isVisible writes are forbidden during speculation"
        );
        let slot = self.node_cold.is_visible.slot(id);
        *slot = Some(slot.unwrap_or(false) || value);
    }

    /// tsrs-native: links-table setter (tsc plain flags mutation).
    /// `nodeLinks.flags &= ~bits` — the sanctioned clears: tsc's
    /// InCheckIdentifier re-entrance latch (getNarrowedTypeOfSymbol
    /// 72012/72015 sets then clears within one computation) and the
    /// AssignmentsMarked unwind revert (tsc cannot fail mid-marking;
    /// our marking can unwind, and a half-marked container must not
    /// stay latched).
    pub fn clear_node_check_flags(
        &mut self,
        speculation_depth: u32,
        id: NodeId,
        bits: tsc_types::NodeCheckFlags,
    ) {
        // The only callers clear scoped latches that may also be set
        // during a candidate. This is the balancing half of that
        // protocol, not a cache publication.
        let _ = speculation_depth;
        let links = self.node.full_slot(id);
        links.check_flags =
            tsc_types::NodeCheckFlags::from_bits(links.check_flags.bits() & !bits.bits());
    }

    /// tsrs-native: links-table setter (tsc plain property write).
    /// tsc `symbol.lastAssignmentPos = …` (markNodeAssignments) —
    /// PLAIN ASSIGNMENT by design: the marking pass overwrites in
    /// document order (last write wins) and flips the sign for
    /// definite assignments within the same pass.
    pub fn set_symbol_last_assignment_pos(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        value: Option<i64>,
    ) {
        let _ = speculation_depth;
        self.symbol_cold.last_assignment_pos.set(id, value);
        // Whatever was kept as final is not: the field moved.
        self.last_assignment_front.forget(id);
    }

    /// The final last-assignment position kept for `id`, if any
    /// ([`LastAssignmentFront`]): `Some(None)` for a symbol never assigned.
    #[inline]
    pub(crate) fn final_last_assignment_pos(&self, id: SymbolId) -> Option<Option<i64>> {
        self.last_assignment_front.get(id)
    }

    /// Keep `position` as the final last-assignment position of `id`: the
    /// caller has seen the symbol's container marked, outside any marking
    /// walk.
    pub(crate) fn keep_final_last_assignment_pos(&mut self, id: SymbolId, position: Option<i64>) {
        self.last_assignment_front.put(id, position);
    }

    /// checkGrammarStatementInAmbientContext's once-flag (90344/90349):
    /// set only when the grammar error actually emitted.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_has_reported_statement_in_ambient_context(&mut self, id: NodeId) {
        self.node_cold
            .has_reported_statement_in_ambient_context
            .set(id, true);
    }

    /// tsrs-native: links-table setter for tsc's direct
    /// `links.containsArgumentsReference` memo-field write.
    ///
    /// The result depends only on the immutable syntax tree and bound
    /// name resolution, so it is safe to retain across speculation.
    pub fn set_node_contains_arguments_reference(
        &mut self,
        speculation_depth: u32,
        id: NodeId,
        value: bool,
    ) {
        let _ = speculation_depth;
        self.node_cold
            .contains_arguments_reference
            .set(id, Some(value));
    }

    /// tsrs-native: links-table setter (tsc plain property write).
    /// getDecoratorCallSignature's memo — PLAIN ASSIGNMENT (tsc writes
    /// the anySignature sentinel first, then possibly overwrites within
    /// the same computation).
    pub fn set_node_decorator_signature(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: Option<crate::state::SignatureId>,
    ) {
        self.node_cold.decorator_signature.set(id, value);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_enum_member_value(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: crate::evaluate::EvaluatorResult,
    ) {
        // A completed member evaluation is a context-independent semantic
        // fact. Keep it across candidate commit/rollback just as the
        // CheckAbort unwind twin below keeps already-filled member slots;
        // only the enclosing enum-values-computed once-flag is provisional.
        let slot = self.node_cold.enum_member_value.slot(id);
        assert!(slot.is_none(), "enum member value rewritten");
        *slot = Some(value);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_enum_values_computed(&mut self, _speculation_depth: u32, id: NodeId) {
        self.node_cold.enum_values_computed.set(id, true);
    }

    /// CheckAbort-unwind twin of set_node_enum_values_computed — the
    /// once-flag must not stay observable after a failed compute
    /// (member value slots that DID fill are correct facts and stay).
    /// Like every other revert twin this deliberately does NOT assert
    /// speculation_depth (the 7.0t convention, m4-review B35): a revert
    /// RESTORES pre-write state, which is always legal, and an unwind
    /// crossing a speculation boundary reaches twins INSIDE the region
    /// while depth > 0 (speculate.rs rolls back before the Err
    /// re-propagates, so OUTER twins fire at the entry depth).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn revert_node_enum_values_computed(&mut self, id: NodeId) {
        self.node_cold.enum_values_computed.clear(id);
    }

    /// tsrs-native: links-table setter (tsc plain property write).
    /// checkTypeParameterListsIdentical's once-latch (84877). Like
    /// tsc, set BEFORE the identity walk runs — re-entry through the
    /// declared-type forcing sees the latch and skips.
    pub fn set_symbol_type_parameters_checked(&mut self, id: SymbolId) {
        self.symbol_cold.type_parameters_checked.set(id, true);
    }

    pub fn set_symbol_interface_checked(&mut self, id: SymbolId) {
        self.symbol_cold.interface_checked.set(id, true);
    }

    pub fn set_symbol_index_signatures_checked(&mut self, id: SymbolId) {
        self.symbol_cold.index_signatures_checked.set(id, true);
    }

    pub fn set_symbol_enum_checked(&mut self, id: SymbolId) {
        self.symbol_cold.enum_checked.set(id, true);
    }

    pub fn set_symbol_function_or_constructor_checked(&mut self, id: SymbolId) {
        self.symbol_cold
            .function_or_constructor_checked
            .set(id, true);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_declared_type(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: LinkSlot<TypeId>,
    ) {
        Self::write_value_slot(self.symbol_declared_type_mut(id), value);
    }

    /// tsrs-native: declared type-parameter singleton initialization.
    ///
    /// `createTypeParameter` allocates the semantic type and stamps
    /// the declaring symbol as one indivisible operation. The type can
    /// immediately become part of another persistent semantic type
    /// (for example `Array<T>`), so its identity must not be replaced
    /// when a candidate transaction closes. This path is restricted to
    /// the diagnostic-free declared-type-parameter constructor.
    pub fn set_fresh_symbol_declared_type(&mut self, id: SymbolId, value: LinkSlot<TypeId>) {
        Self::write_value_slot(self.symbol_declared_type_mut(id), value);
    }

    /// tsrs-native: publish a class or interface declared-type identity
    /// monotonically across Rust overload-candidate transactions.
    ///
    /// Publish the declaration-owned identity of a class or interface.
    ///
    /// This is deliberately monotone across candidate speculation. A
    /// selected or rejected overload can retain a TypeId that points at
    /// the declared type through a signature or structurally interned
    /// reference. Rolling the symbol slot back would let the same symbol
    /// mint a second declared TypeId, splitting recursive relation keys.
    /// The class/interface constructor is diagnostic-free and completes
    /// before this publication, so no candidate-dependent result crosses
    /// the boundary.
    pub fn set_declaration_owned_symbol_declared_type(
        &mut self,
        id: SymbolId,
        value: LinkSlot<TypeId>,
    ) {
        Self::write_value_slot(self.symbol_declared_type_mut(id), value);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_type(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: LinkSlot<TypeId>,
    ) {
        self.update_symbol_type(id, |slot| Self::write_value_slot(slot, value));
    }

    /// Retain a completed declaration-owned value type across completed
    /// overload candidates. Upstream accessor resolution fills links.type
    /// once, including when a candidate is rejected. Recomputing that type
    /// later can encounter a different contextual type and introduce a cycle.
    /// tsrs-native: setter for upstream's accessor once-result.
    pub fn set_symbol_type_once(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: LinkSlot<TypeId>,
    ) {
        self.update_symbol_type(id, |slot| Self::write_value_slot(slot, value));
    }

    /// tsrs-native: candidate-local contextual symbol initialization.
    ///
    /// The parameter type must remain stable while a candidate is checked.
    /// It persists with the ContextChecked flag, matching tsc's
    /// cross-candidate contextual pin. The plain assignment also preserves tsc's
    /// `unknown` binding-pattern replacement.
    pub fn set_symbol_type_contextual(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: LinkSlot<TypeId>,
    ) {
        self.update_symbol_type(id, |slot| {
            note_resolving_transition(slot.is_resolving(), value.is_resolving());
            *slot = value.into();
        });
    }

    /// tsrs-native: fresh synthetic-symbol initialization.
    ///
    /// Initialize the type carried by a freshly allocated synthetic
    /// symbol. The symbol and this slot form one semantic object, so
    /// construction is safe inside a candidate trial.
    pub fn set_fresh_symbol_type(&mut self, id: SymbolId, value: LinkSlot<TypeId>) {
        self.update_symbol_type(id, |slot| Self::write_value_slot(slot, value));
    }

    /// tsrs-native: links-table setter (tsc plain property write).
    /// getTypeOfFuncClassEnumModule's memo write (56824) is a PLAIN
    /// ASSIGNMENT: a self-referential heritage clause (`class C
    /// extends C`) re-enters through getBaseTypeVariableOfClass and
    /// fills the slot mid-flight — tsc's outer write overwrites the
    /// re-entrant fill (the resolvedSignature 77505 precedent). Only
    /// that caller may rewrite Resolved→Resolved.
    pub fn set_symbol_type_func_class_enum_module(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: TypeId,
    ) {
        self.update_symbol_type(id, |slot| *slot = LinkSlot::Resolved(value).into());
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_synthetic(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        check_flags: tsc_types::CheckFlags,
        containing_type: TypeId,
        type_of_symbol: TypeId,
    ) {
        let _ = speculation_depth;
        let links = self.transient_symbol_mut(id);
        links.check_flags = check_flags;
        Self::write_value_slot(
            &mut links.type_of_symbol,
            LinkSlot::Resolved(type_of_symbol),
        );
        self.symbol_cold
            .containing_type
            .set(id, Some(containing_type));
    }

    /// tsrs-native: group tsc's direct DeferredType symbol-link writes into
    /// one initialization of a freshly synthesized Rust symbol entry.
    ///
    /// Initialize tsc's DeferredType recipe on a freshly synthesized
    /// union/intersection property. The result slots intentionally remain
    /// vacant until getTypeOfSymbol/getWriteTypeOfSymbol observes them.
    pub fn set_symbol_synthetic_deferred(
        &mut self,
        id: SymbolId,
        check_flags: tsc_types::CheckFlags,
        containing_type: TypeId,
        constituents: Vec<TypeId>,
        write_constituents: Option<Vec<TypeId>>,
    ) {
        self.transient_symbol_mut(id).check_flags = tsc_types::CheckFlags::from_bits(
            check_flags.bits() | tsc_types::CheckFlags::DEFERRED_TYPE.bits(),
        );
        let cold = &mut self.symbol_cold;
        cold.containing_type.set(id, Some(containing_type));
        cold.deferral_parent.set(id, Some(containing_type));
        cold.deferral_constituents.set(id, Some(constituents));
        cold.deferral_write_constituents.set(id, write_constituents);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_is_discriminant(&mut self, id: SymbolId, value: bool) {
        self.symbol_cold
            .is_discriminant_property
            .set(id, Some(value));
    }

    /// tsrs-native: links-table setter for tsc's
    /// `links.isDeclarationWithCollidingName` memo write
    /// (isSymbolOfDeclarationWithCollidingName 87936/87949/87951). The
    /// verdict reads bound names and published check flags; the emit
    /// resolver computes it outside any speculative context.
    pub fn set_symbol_is_declaration_with_colliding_name(&mut self, id: SymbolId, value: bool) {
        self.symbol_cold
            .is_declaration_with_colliding_name
            .set(id, Some(value));
    }

    /// tsrs-native: SymbolLinks write adapter for tsc's direct
    /// links.isConstructorDeclaredProperty assignment. The verdict
    /// depends only on bound declarations and their annotations, so it
    /// remains valid across speculation like tsc's own memo.
    pub fn set_symbol_is_constructor_declared_property(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        value: bool,
    ) {
        let _ = speculation_depth;
        self.symbol_cold
            .is_constructor_declared_property
            .set(id, Some(value));
    }

    /// tsrs-native: Err-unwind twin for isConstructorDeclaredProperty's leading
    /// false recursion sentinel. TypeScript cannot throw from the
    /// synchronous worker, while Rust's checked dependency chain can
    /// return CheckAbort; a failed computation must remain retryable.
    pub fn clear_symbol_is_constructor_declared_property(&mut self, id: SymbolId) {
        self.symbol_cold.is_constructor_declared_property.clear(id);
    }

    /// tsrs-native: getUnionOrIntersectionProperty's propertyCache
    /// read (59248).
    pub fn union_property(&self, key: &(TypeId, EscapedName, bool)) -> Option<SymbolId> {
        let &(ty, name, skip) = key;
        let properties = self.union_property_cache.get(&(ty, name))?;
        if skip {
            properties.plain
        } else {
            properties.augmented
        }
    }

    /// Publish only the requested variant.
    pub fn set_union_property(&mut self, key: (TypeId, EscapedName, bool), value: SymbolId) {
        let (ty, name, skip) = key;
        let properties = self.union_property_cache.entry((ty, name)).or_default();
        if skip {
            properties.plain = Some(value);
        } else {
            properties.augmented = Some(value);
        }
    }

    /// A complete plain property can also answer the augmented lookup,
    /// provided that slot is still empty after recursive synthesis.
    pub(crate) fn set_complete_plain_union_property(
        &mut self,
        ty: TypeId,
        name: EscapedName,
        value: SymbolId,
    ) {
        let properties = self.union_property_cache.entry((ty, name)).or_default();
        properties.plain = Some(value);
        properties.augmented.get_or_insert(value);
    }

    /// `links.uniqueESSymbolType = ...` (getESSymbolLikeTypeForNode
    /// 63127).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_unique_es_symbol_type(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        ty: TypeId,
    ) {
        self.symbol_cold.unique_es_symbol_type.set(id, Some(ty));
    }

    /// tsc createSymbol's checkFlags seed (47656) for transient symbols
    /// created outside the synthetic-property path.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_check_flags(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        check_flags: tsc_types::CheckFlags,
    ) {
        let _ = speculation_depth;
        self.transient_symbol_mut(id).check_flags = check_flags;
    }

    /// `links.nameType = ...` on a fresh transient symbol (getSpreadSymbol
    /// 63054, checkObjectLiteral's late-bound member 74193).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_name_type(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        name_type: Option<TypeId>,
    ) {
        let _ = speculation_depth;
        self.transient_symbol_mut(id).name_type = name_type;
    }

    /// tsc-port: getSpecifierForModuleSymbol @6.0.3 (links.specifierCache write)
    /// tsc-hash: fb54cac83c15aa20c8dce40fd36a3e787e8fb678220640bc94fafddc12586efa
    /// tsc-span: _tsc.js:53103-53105
    /// Emit-only cache write (h2-7a-m-3 §3a): non-speculative contexts only —
    /// the dormant specifier synthesis runs outside check-phase speculation.
    pub fn set_symbol_specifier_cache_entry(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        cache_key: JsString,
        specifier: (JsString, Option<TypeId>),
    ) {
        debug_assert_eq!(
            speculation_depth, 0,
            "specifier cache writes are emit-side and non-speculative"
        );
        let _ = speculation_depth;
        self.symbol_cold
            .specifier_cache
            .slot(id)
            .get_or_insert_with(Default::default)
            .insert(cache_key, specifier);
    }

    /// tsc-port: getAlternativeContainingModules @6.0.3
    /// (links.extendedContainersByFile write, _tsc.js:49972)
    pub fn set_symbol_extended_containers_by_file(
        &mut self,
        id: SymbolId,
        file_index: usize,
        chains: Vec<Vec<SymbolId>>,
    ) {
        self.symbol_cold
            .extended_containers_by_file
            .slot(id)
            .insert(file_index, chains);
    }

    /// tsc-port: getAlternativeContainingModules @6.0.3
    /// (links.extendedContainers write, _tsc.js:49988)
    pub fn set_symbol_extended_containers(&mut self, id: SymbolId, chains: Vec<Vec<SymbolId>>) {
        self.symbol_cold.extended_containers.set(id, Some(chains));
    }

    /// tsrs-native: grouped LinksTables setter for tsc
    /// resolveMappedTypeMembers' fresh property-link writes
    /// (58549-58551).
    pub fn set_symbol_mapped_links(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        mapped_type: TypeId,
        name_type: TypeId,
        key_type: TypeId,
    ) {
        let _ = speculation_depth;
        self.transient_symbol_mut(id).name_type = Some(name_type);
        let cold = &mut self.symbol_cold;
        let previous_mapped_type = cold.mapped_type.replace(id, Some(mapped_type));
        let previous_key_type = cold.key_type.replace(id, Some(key_type));
        assert!(
            previous_mapped_type.is_none() && previous_key_type.is_none(),
            "mapped symbol links rewritten"
        );
    }

    /// tsrs-native: grouped fresh-link writes from
    /// resolveReverseMappedTypeMembers (58441-58450).
    pub fn set_symbol_reverse_mapped_links(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        name_type: Option<TypeId>,
        property_type: TypeId,
        mapped_type: TypeId,
        constraint_type: TypeId,
    ) {
        let _ = speculation_depth;
        self.transient_symbol_mut(id).name_type = name_type;
        let cold = &mut self.symbol_cold;
        let previous_property_type = cold.property_type.replace(id, Some(property_type));
        let previous_mapped_type = cold.mapped_type.replace(id, Some(mapped_type));
        let previous_constraint_type = cold.constraint_type.replace(id, Some(constraint_type));
        assert!(
            previous_mapped_type.is_none()
                && previous_property_type.is_none()
                && previous_constraint_type.is_none(),
            "reverse-mapped symbol links rewritten"
        );
    }

    /// tsrs-native: grouped LinksTables setter for tsc
    /// resolveMappedTypeMembers' duplicate-remap union update
    /// (58537-58538).
    pub fn update_symbol_mapped_name_and_key(
        &mut self,
        id: SymbolId,
        name_type: TypeId,
        key_type: TypeId,
    ) {
        assert!(
            self.symbol_cold.mapped_type.get(id).is_some(),
            "only mapped symbols merge name/key links"
        );
        self.transient_symbol_mut(id).name_type = Some(name_type);
        self.symbol_cold.key_type.set(id, Some(key_type));
    }

    /// `links.target = ...` (checkObjectLiteral 74209 — the object
    /// literal member's source symbol, not the instantiation target).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_target(&mut self, speculation_depth: u32, id: SymbolId, target: SymbolId) {
        let _ = speculation_depth;
        self.transient_symbol_mut(id).target = Some(target);
    }

    /// `links.originatingImport = referenceParent` on a fresh interop
    /// clone (cloneTypeAsModuleType 49769).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_originating_import(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        reference_parent: NodeId,
    ) {
        // Like `target` above: the clone is created for this resolution
        // (tsc returns a fresh clone per call), so the write is candidate-
        // local and a speculative overload candidate may make it.
        let _ = speculation_depth;
        self.symbol_cold
            .originating_import
            .set(id, Some(reference_parent));
    }

    /// `links.leftSpread/rightSpread` (getSpreadType 63024-63025).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_spread_pair(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        left: SymbolId,
        right: SymbolId,
    ) {
        // A memo keyed by its own operands: tsc rewrites it in any check
        // mode, and a candidate's pair is only ever read back with its
        // operands.
        let _ = speculation_depth;
        self.symbol_cold.left_spread.set(id, Some(left));
        self.symbol_cold.right_spread.set(id, Some(right));
    }

    /// The parent of the fabricated value declaration of a synthesized JSX
    /// `children` property. The caller initializes a freshly synthesized
    /// symbol, so the stamp belongs to the transaction.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// symbol-field access; no standalone tsc function.
    pub fn set_symbol_fabricated_declaration_parent(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        parent: NodeId,
    ) {
        let _ = speculation_depth;
        self.symbol_cold
            .fabricated_declaration_parent
            .set(id, Some(parent));
    }

    /// `links.syntheticOrigin` (getSpreadSymbol 63052 /
    /// getAnonymousPartialType 62955). Every caller initializes a freshly
    /// synthesized symbol, so this semantic stamp belongs to the transaction.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_synthetic_origin(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        origin: SymbolId,
    ) {
        let _ = speculation_depth;
        self.symbol_cold.synthetic_origin.set(id, Some(origin));
    }

    /// `type.literalType = cloneTypeReference(type)` (createArrayLiteralType
    /// 74039) — once-per-reference like the tsc field write.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_literal_type(&mut self, id: TypeId, literal: TypeId) {
        let slot = self.type_cold.literal_type.slot(id);
        assert!(slot.is_none(), "literalType rewritten");
        *slot = Some(literal);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_promised_type_of_promise(&mut self, id: TypeId, promised: TypeId) {
        let slot = self.type_cold.promised_type_of_promise.slot(id);
        assert!(slot.is_none(), "promisedTypeOfPromise rewritten");
        *slot = Some(promised);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_awaited_type_of_type(&mut self, id: TypeId, awaited: TypeId) {
        let slot = self.type_cold.awaited_type_of_type.slot(id);
        assert!(slot.is_none(), "awaitedTypeOfType rewritten");
        *slot = Some(awaited);
    }

    /// checkAssertionWorker's links.assertionExpressionType stamp —
    /// re-checks overwrite (tsc reassigns freely).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_assertion_expression_type(
        &mut self,
        speculation_depth: u32,
        id: NodeId,
        ty: TypeId,
    ) {
        let _ = speculation_depth;
        self.node_cold.assertion_expression_type.set(id, Some(ty));
    }

    /// getInstantiationExpressionType's STORE-BEFORE-ERROR map insert.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_instantiation_expression_type(
        &mut self,
        speculation_depth: u32,
        id: NodeId,
        expr_type: TypeId,
        result: TypeId,
    ) {
        // A compute-once map keyed by the expression type: tsc fills it in
        // any check mode and the entry does not depend on the candidate.
        let _ = speculation_depth;
        self.node_cold
            .instantiation_expression_types
            .slot(id)
            .get_or_insert_with(Default::default)
            .insert(expr_type, result);
    }

    /// tsc `symbol.isReferenced = SymbolFlags.All` — freely repeatable.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_is_referenced(&mut self, speculation_depth: u32, id: SymbolId) {
        let _ = speculation_depth;
        *self.symbol_is_referenced_mut(id) = tsc_types::SymbolFlags::ALL;
    }

    /// tsrs-native: Links-table adapter for tsc resolveNameHelper
    /// 19767-19769: `result.isReferenced |= meaning`; no standalone
    /// tsc function.
    pub fn add_symbol_reference_meaning(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        meaning: tsc_types::SymbolFlags,
    ) {
        let _ = speculation_depth;
        *self.symbol_is_referenced_mut(id) |= meaning;
    }

    /// tsrs-native: grow-only LinksTables setter for tsc
    /// `getSymbolLinks(symbol).referenced = true`; freely repeatable.
    pub fn set_symbol_alias_referenced(&mut self, speculation_depth: u32, id: SymbolId) {
        let _ = speculation_depth;
        self.symbol_cold.alias_referenced.set(id, true);
    }

    /// nonExistentPropCheckCache add (75419-75423): returns true when
    /// the key was NEW (the caller reports), false on a repeat.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn insert_node_non_existent_prop_key(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        key: String,
    ) -> bool {
        self.node_cold
            .non_existent_prop_check_cache
            .slot(id)
            .insert(key)
    }

    /// getPropertiesOfUnionOrIntersectionType's tail assignment (58743) is
    /// UNGUARDED in tsc: combining a property can force the SAME union's
    /// properties again (a mapped or indexed access over the union
    /// re-enters through getReducedApparentType), the inner call caches
    /// first, and the outer assignment overwrites it with its own list of
    /// combined symbols. The outer result wins — the third sanctioned
    /// write-twice site (see overwrite_type_reference_resolution).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_resolved_properties(&mut self, id: TypeId, value: crate::state::SymbolIds) {
        let slot = self.type_cold.resolved_properties.slot(id);
        if matches!(slot, LinkSlot::Resolved(_)) {
            *slot = LinkSlot::Resolved(value);
            return;
        }
        Self::write_slot(slot, LinkSlot::Resolved(value));
    }

    /// tsrs-native: publish getSignaturesOfType's Array/ReadonlyArray
    /// fallback cache through the Rust Links table's non-speculative setter.
    ///
    /// getSignaturesOfType's Array/ReadonlyArray union-member fallback
    /// cache (59397-59413).
    pub fn set_type_array_fallback_signatures(
        &mut self,
        id: TypeId,
        value: crate::state::SignatureIds,
    ) {
        Self::write_slot(
            self.type_cold.array_fallback_signatures.slot(id),
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_resolved_reduced_type(&mut self, id: TypeId, value: TypeId) {
        self.type_cold
            .resolved_reduced_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_union_key_property(&mut self, id: TypeId, value: UnionKeyProperty) {
        Self::write_slot(
            self.type_cold.union_key_property.slot(id),
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: initialize `result.pattern` (56522/56541) once on
    /// a fresh (or freshly-cloned) type. The type and its pattern form
    /// one semantic object, so construction is safe inside speculation.
    pub fn set_fresh_type_pattern(&mut self, id: TypeId, pattern: NodeId) {
        let slot = self.type_cold.pattern.slot(id);
        assert!(slot.is_none(), "type pattern rewritten");
        *slot = Some(pattern);
    }

    /// `type.widened = result` (getWidenedTypeWithContext 68049) —
    /// written by the first context-free widening; EQUAL-value
    /// rewrites are tolerated (tsc overwrites idempotently; the
    /// resolvedSymbol precedent from 5.5e).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_widened(&mut self, id: TypeId, widened: TypeId) {
        let slot = self.type_cold.widened.slot(id);
        assert!(
            slot.is_none() || *slot == Some(widened),
            "type widened memo rewritten with a DIFFERENT value"
        );
        *slot = Some(widened);
    }

    /// tsrs-native: the links half of tsgo's
    /// `c.iterationTypesCache[key] = result` (checker.go:6484), a plain
    /// assignment keyed by the type and its use's CACHE_FLAGS.
    pub fn set_iteration_types(
        &mut self,
        key: crate::iterate::IterationTypesKey,
        value: crate::iterate::IterationTypesResult,
    ) {
        // This is a pure, reproducible memo. Candidate-local callers
        // already carry `value`, so publishing it is unnecessary and
        // would let a rejected overload warm shared type state.
        self.type_cold.iteration_types.insert(key, value);
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_parameter_constraint(&mut self, id: TypeId, value: TypeId) {
        // A declared or targeted type parameter's constraint is a cold,
        // reproducible cache. Candidate checking must not publish it beyond
        // the speculation boundary.
        Self::write_value_slot(
            &mut self.ty.slot(id).type_parameter_constraint,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: fresh type-parameter initialization.
    ///
    /// Initializes the constraint of a type parameter created inside the
    /// current transaction. Unlike the lazy cache setter above, this is part
    /// of the fresh type's semantic state and may be written speculatively.
    pub fn set_fresh_type_parameter_constraint(&mut self, id: TypeId, value: TypeId) {
        Self::write_value_slot(
            &mut self.ty.slot(id).type_parameter_constraint,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: one-write TypeLinks setter for tsc
    /// MappedType.typeParameter.
    pub fn set_mapped_type_parameter(&mut self, id: TypeId, value: TypeId) {
        Self::write_slot(
            &mut self.type_cold.mapped_types.slot(id).parameter,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: initialize the type parameter owned by a freshly
    /// allocated mapped-type instantiation.
    pub fn set_fresh_mapped_type_parameter(&mut self, id: TypeId, value: TypeId) {
        Self::write_slot(
            &mut self.type_cold.mapped_types.slot(id).parameter,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: one-write TypeLinks setter for tsc
    /// MappedType.constraintType.
    pub fn set_mapped_constraint_type(&mut self, id: TypeId, value: TypeId) {
        Self::write_slot(
            &mut self.type_cold.mapped_types.slot(id).constraint,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: one-write TypeLinks setter for tsc
    /// MappedType.nameType; None is a resolved absence.
    pub fn set_mapped_name_type(&mut self, id: TypeId, value: Option<TypeId>) {
        Self::write_slot(
            self.type_cold.mapped_name_type.slot(id),
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: one-write TypeLinks setter for tsc
    /// MappedType.templateType.
    pub fn set_mapped_template_type(&mut self, id: TypeId, value: TypeId) {
        Self::write_slot(
            &mut self.type_cold.mapped_types.slot(id).template,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: one-write TypeLinks setter for tsc
    /// MappedType.modifiersType.
    pub fn set_mapped_modifiers_type(&mut self, id: TypeId, value: TypeId) {
        Self::write_slot(
            &mut self.type_cold.mapped_types.slot(id).modifiers,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: LinksTables setter for tsc
    /// `mappedType.containsError = true` on a mapped-property type
    /// resolution cycle (58581).
    pub fn set_mapped_contains_error(&mut self, id: TypeId) {
        self.type_cold.mapped_contains_error.set(id, true);
    }

    #[inline]
    pub(crate) fn mapped_apparent_type(&mut self, id: TypeId) -> Option<TypeId> {
        self.recent_mapped
            .lookup(id, &self.type_cold.mapped_apparent_type)
    }

    #[inline]
    pub(crate) fn intersection_apparent_type(&mut self, id: TypeId) -> Option<TypeId> {
        self.recent_intersection
            .lookup(id, &self.type_cold.intersection_apparent_type)
    }

    /// tsrs-native: one-write TypeLinks setter for tsc
    /// MappedType.resolvedApparentType.
    pub fn set_mapped_apparent_type(&mut self, id: TypeId, value: TypeId) {
        self.type_cold
            .mapped_apparent_type
            .write(id, LinkSlot::Resolved(value));
        self.recent_mapped.set(id, value);
    }

    pub fn set_intersection_apparent_type(&mut self, id: TypeId, value: TypeId) {
        // Go assigns after computation, including re-entrant completion.
        self.type_cold
            .intersection_apparent_type
            .replace(id, LinkSlot::Resolved(value));
        self.recent_intersection.set(id, value);
    }

    pub fn set_uniform_union_type(&mut self, id: TypeId, value: bool) {
        Self::write_slot(
            self.type_cold.uniform_union_type.slot(id),
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: one-write ConditionalType.resolvedTrueType setter.
    pub fn set_conditional_true_type(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .conditional_true_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: one-write ConditionalType.resolvedFalseType setter.
    pub fn set_conditional_false_type(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .conditional_false_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: one-write ConditionalType.resolvedInferredTrueType setter.
    pub fn set_conditional_inferred_true_type(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .conditional_inferred_true_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: one-write ConditionalType.resolvedDefaultConstraint setter.
    pub fn set_conditional_default_constraint(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .conditional_default_constraint
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: one-write resolvedConstraintOfDistributive setter.
    pub fn set_conditional_constraint_of_distributive(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: Option<TypeId>,
    ) {
        if self
            .type_cold
            .conditional_constraint_of_distributive
            .get(id)
            .resolved()
            .is_some_and(|existing| existing == value)
        {
            return;
        }
        Self::write_slot(
            self.type_cold
                .conditional_constraint_of_distributive
                .slot(id),
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_resolved_base_constraint(&mut self, id: TypeId, value: TypeId) {
        Self::write_value_slot(
            &mut self.ty.slot(id).resolved_base_constraint,
            LinkSlot::Resolved(value),
        );
    }

    /// tsrs-native: links-table setter (tsc plain property write).
    /// getSimplifiedIndexedAccessType's per-direction cache
    /// (62471-62475): Resolving parks the circular sentinel, Resolved
    /// stores the simplification.
    pub fn set_type_simplified(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        writing: bool,
        value: LinkSlot<TypeId>,
    ) {
        self.type_cold.simplified_mut(writing).write(id, value);
    }

    /// tsrs-native: Err-unwind twin for the simplified cache — tsc
    /// cannot fail inside getSimplifiedIndexedAccessType, so an
    /// CheckAbort unwind that left the sentinel must revert to
    /// Vacant; a later query re-simplifies instead of observing a
    /// phantom mid-flight sentinel.
    pub fn revert_type_simplified(&mut self, id: TypeId, writing: bool) {
        let cache = self.type_cold.simplified_mut(writing);
        assert!(
            cache.get(id).is_resolving(),
            "simplified revert without an in-progress simplification for {id:?}"
        );
        note_resolving_transition(true, false);
        cache.clear(id);
    }

    /// lateBindMember's two-phase resolvedSymbol write (57665/57689):
    /// the member's own binder symbol parks first (the re-entrancy
    /// guard — checkComputedPropertyName may demand the container
    /// mid-bind), then the LATE symbol replaces it. This protocol
    /// setter permits that one rewrite; member-declaration nodes are
    /// disjoint from the identifier/access kinds the strict setter
    /// serves.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_resolved_symbol_late_bind(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: SymbolId,
    ) {
        self.node.write_symbol(id, LinkSlot::Resolved(value).into());
    }

    /// Err-unwind twin for the late-bind protocol: a container
    /// resolution cut short by CheckAbort must leave every member it
    /// touched re-bindable — a parked memo would short-circuit the
    /// retry's lateBindMember and DROP the member from the rebuilt
    /// late table (5.7b review round #2).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn revert_node_resolved_symbol_late_bind(&mut self, id: NodeId) {
        self.node.write_symbol(id, LinkSlot::Vacant.into());
    }

    /// Err-unwind twin for `links.lateSymbol`.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn clear_symbol_late_symbol(&mut self, id: SymbolId) {
        self.symbol_cold.late_symbol.clear(id);
    }

    /// tsc reassigns links.resolvedSymbol unconditionally on every
    /// checkPropertyAccessExpression run — re-checks (the compound
    /// assignment writeOnly pass 80311, the condition-walker forcing
    /// 87443) legitimately rewrite the SAME value. Two different-value
    /// rewrites are sanctioned since the 5.8e interface lift, both
    /// with tsc's last-write-wins result:
    /// - EARLY→LATE: a property access checked DURING late-table
    ///   construction resolves through the pre-published early table;
    ///   the re-check resolves the member's late twin (verified via
    ///   links.lateSymbol).
    /// - Re-instantiation: each check run of an expression like
    ///   `[…].concat` re-instantiates the lib member against that
    ///   run's fresh literal type, so the two writes carry distinct
    ///   instantiated symbols over the SAME declaration symbol
    ///   (verified via the links.target chain).
    ///
    /// Any other different-value rewrite is a later check's result over a
    /// candidate's persisted one and also wins.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_resolved_symbol(
        &mut self,
        _speculation_depth: u32,
        id: NodeId,
        value: SymbolId,
    ) {
        NodeLinksCursor::new(id).set_symbol(self, value)
    }

    /// Read the declaration's cached outer parameter list, including an empty one.
    #[inline]
    pub(crate) fn node_outer_type_parameters(
        &mut self,
        id: NodeId,
    ) -> Option<tsc_types::TypeListId> {
        self.node_cold.outer_type_parameters.get(id)
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_node_outer_type_parameters(&mut self, id: NodeId, value: tsc_types::TypeListId) {
        self.node_cold.outer_type_parameters.set(id, value);
    }

    /// tsrs-native: createUnionOrIntersectionProperty's identical-
    /// instantiation clone links (59179-59182) as one asserted setter —
    /// containingType + the source's mapper (unconditional in tsc;
    /// None clears nothing because the clone is fresh).
    pub fn set_symbol_union_clone_links(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        containing_type: TypeId,
        mapper: Option<MapperId>,
    ) {
        let _ = speculation_depth;
        self.transient_symbol_mut(id).mapper = mapper;
        self.symbol_cold
            .containing_type
            .set(id, Some(containing_type));
    }

    /// instantiateSymbol's transient-links seed (63455-63461): target +
    /// mapper (+ the nameType copy) written once at creation.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_instantiation_links(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        target: SymbolId,
        mapper: MapperId,
        name_type: Option<TypeId>,
        check_flags: tsc_types::CheckFlags,
    ) {
        let _ = speculation_depth;
        let links = self.transient_symbol_mut(id);
        assert!(
            links.target.is_none() && links.mapper.is_none(),
            "instantiation links written twice for {id:?}"
        );
        links.check_flags = check_flags;
        links.target = Some(target);
        links.mapper = Some(mapper);
        links.name_type = name_type;
    }

    /// getTypeWithSyntheticDefaultImportType's synthType.syntheticType
    /// stamp (77794/77817) — the `if (!synthType.syntheticType)` guard
    /// makes this write-once.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_synthetic_type(&mut self, id: TypeId, value: TypeId) {
        let slot = self.type_cold.synthetic_type.slot(id);
        assert!(slot.is_none(), "syntheticType written twice for {id:?}");
        *slot = Some(value);
    }

    /// tsrs-native: links-table setter for tsc's type.defaultOnlyType write.
    pub fn set_type_default_only_type(&mut self, id: TypeId, value: TypeId) {
        let slot = self.type_cold.default_only_type.slot(id);
        assert!(slot.is_none(), "defaultOnlyType written twice for {id:?}");
        *slot = Some(value);
    }

    /// getResolvedMembersOrExportsOfSymbol's links[resolutionKind]
    /// cache (57717/57763).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_resolved_members(
        &mut self,
        id: SymbolId,
        value: Arc<tsc_binder::SymbolTable>,
    ) {
        self.symbol_cold
            .resolved_members
            .write(id, LinkSlot::Resolved(value));
    }

    /// The late-binding pre-write/rewrite protocol (57717 → 57763):
    /// the EARLY table parks in the slot so re-entrant reads observe
    /// it mid-bind, then the combined table rewrites. Err unwinds must
    /// revert to Vacant (tsc cannot fail here) — a parked early table
    /// left behind would silently hide late members from later
    /// queries.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_resolved_members_late_bind(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        value: Arc<tsc_binder::SymbolTable>,
    ) {
        let _ = speculation_depth;
        let cache = &mut self.symbol_cold.resolved_members;
        let previous = cache.replace(id, LinkSlot::Resolved(value));
        note_resolving_transition(previous.is_resolving(), false);
    }

    /// Err-unwind twin for the late-binding protocol.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn revert_symbol_resolved_members(&mut self, id: SymbolId) {
        note_resolving_transition(self.symbol_cold.resolved_members.is_resolving(id), false);
        self.symbol_cold.resolved_members.clear(id);
    }

    /// The resolvedExports flavor of the late-binding protocol.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_resolved_exports_late_bind(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        value: Arc<tsc_binder::SymbolTable>,
    ) {
        let _ = speculation_depth;
        let cache = &mut self.symbol_cold.resolved_exports;
        let previous = cache.replace(id, LinkSlot::Resolved(value));
        note_resolving_transition(previous.is_resolving(), false);
    }

    /// Err-unwind twin for the resolvedExports flavor.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn revert_symbol_resolved_exports(&mut self, id: SymbolId) {
        note_resolving_transition(self.symbol_cold.resolved_exports.is_resolving(id), false);
        self.symbol_cold.resolved_exports.clear(id);
    }

    /// tsrs-native: links accessor — resolveAlias' aliasTarget slot
    /// protocol writer (the tsc counterpart is the inline assignment
    /// family inside resolveAlias 49118-49134).
    ///
    /// The alias-target memo: written once, by the resolveAlias frame
    /// that owns the symbol's `AliasTarget` resolution (a cycle
    /// re-entry returns unknownSymbol without writing).
    pub fn set_symbol_alias_target(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: LinkSlot<SymbolId>,
    ) {
        self.symbol_cold.alias_target.write(id, value);
    }

    /// tsrs-native: initialize a freshly synthesized alias symbol.
    ///
    /// The wrapper symbol and its pre-resolved target are constructed
    /// together; no pre-existing cache entry is published.
    pub fn set_fresh_symbol_alias_target(&mut self, id: SymbolId, value: LinkSlot<SymbolId>) {
        self.symbol_cold.alias_target.write(id, value);
    }

    /// tsrs-native: links accessor — AliasSymbolLinks.typeOnlyDeclaration.
    /// The callers (markSymbolOfAliasDeclarationIfTypeOnly and
    /// resolveIndirectionAlias) write only an unset slot; this setter is the
    /// raw store.
    pub fn set_symbol_type_only_declaration(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        value: NodeId,
    ) {
        self.symbol_cold.type_only_declaration.set(id, Some(value));
    }

    /// tsrs-native: links accessor — the MODULE flavor of
    /// resolvedExports (getExportsOfModule 49838):
    /// written together with typeOnlyExportStarMap. tsc's unguarded
    /// tail assignment tolerates a deterministic re-entrant duplicate
    /// (the worker has no sentinel), so Resolved→Resolved(equal) is
    /// accepted; a DIFFERENT table is a protocol bug.
    /// Forget a module's resolved exports (and its type-only export-star
    /// map): tsgo keeps the exports `getExportsOfModule` resolves apart from
    /// the late-bound table `getResolvedMembersOrExportsOfSymbol` fills, so
    /// a module augmentation merged into a transient module (in place) is
    /// seen by the exports resolved afterwards; here both share this slot.
    pub fn clear_symbol_module_exports(&mut self, id: SymbolId) {
        let cold = &mut self.symbol_cold;
        cold.resolved_exports.clear(id);
        cold.type_only_export_star_map.set(id, None);
    }

    pub fn set_symbol_module_exports(
        &mut self,
        id: SymbolId,
        exports: Arc<tsc_binder::SymbolTable>,
        type_only_export_star_map: Option<rustc_hash::FxHashMap<EscapedName, NodeId>>,
    ) {
        // The worker owns its cycle guard and returns the completed
        // table directly. A candidate may consume that table without
        // publishing it to the shared module-symbol memo.
        let cold = &mut self.symbol_cold;
        use std::collections::hash_map::Entry;
        let published = match cold.resolved_exports.values.entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(Some(exports));
                true
            }
            Entry::Occupied(mut entry) => match entry.get() {
                None => {
                    note_resolving_transition(true, false);
                    entry.insert(Some(exports));
                    true
                }
                Some(existing) if Arc::ptr_eq(existing, &exports) || **existing == *exports => {
                    false
                }
                Some(_) => {
                    panic!("module resolvedExports rewritten with a different table: {id:?}")
                }
            },
        };
        if published {
            cold.type_only_export_star_map
                .set(id, type_only_export_star_map);
        }
    }

    /// tsrs-native: links accessor — links.exportsChecked once-latch
    /// (checkExternalModuleExports 86445); monotone.
    pub fn set_symbol_exports_checked(&mut self, id: SymbolId) {
        self.symbol_cold.exports_checked.set(id, true);
    }

    /// tsrs-native: links accessor — links.immediateTarget
    /// (getImmediateAliasedSymbol 50097); compute-once.
    pub fn set_symbol_immediate_target(&mut self, id: SymbolId, value: Option<SymbolId>) {
        // A speculative alias query may consume the freshly computed
        // immediate target, but must not publish that memo globally.
        let cache = &mut self.symbol_cold.immediate_target;
        let slot = cache.get(id);
        match slot {
            None => {
                cache.set(id, Some(value));
            }
            Some(existing) if existing == value => {}
            _ => panic!("immediateTarget rewritten: {slot:?} -> {value:?}"),
        }
    }

    /// tsrs-native: links accessor — links.cjsExportMerged (49697);
    /// compute-once, the same merged symbol may be re-stamped.
    pub fn set_symbol_cjs_export_merged(&mut self, id: SymbolId, value: SymbolId) {
        let slot = self.symbol_cold.cjs_export_merged.slot(id);
        match slot {
            None => *slot = Some(value),
            Some(existing) if *existing == value => {}
            _ => panic!("cjsExportMerged rewritten: {slot:?} -> {value:?}"),
        }
    }

    /// `links.inferredClassSymbol.set(getSymbolId(inferred), inferred)`
    /// (mergeJSSymbols 77538). This is a grow-only source-symbol cache;
    /// it is published with the fresh inferred semantic symbol even
    /// during speculation. The corresponding transient mutation or
    /// cloneSymbol merged-symbol redirection is likewise persistent.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_inferred_class_symbol(
        &mut self,
        speculation_depth: u32,
        source: SymbolId,
        inferred: SymbolId,
    ) {
        let _ = speculation_depth;
        let cache = self.symbol_cold.inferred_class_symbols.slot(source);
        match cache.get(&inferred).copied() {
            None => {
                cache.insert(inferred, inferred);
            }
            Some(existing) if existing == inferred => {}
            Some(existing) => {
                panic!("inferredClassSymbol rewritten for {source:?}/{inferred:?}: {existing:?}")
            }
        }
    }

    /// `links.lateSymbol = ...` (addDeclarationToLateBoundSymbol 57652)
    /// on the MEMBER's binder symbol.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_late_symbol(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        late: SymbolId,
    ) {
        self.symbol_cold.late_symbol.set(id, Some(late));
    }

    /// resolveDeclaredMembers' declared-members stamp (57604-57613),
    /// written once per class/interface/tuple target.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_declared_members(&mut self, id: TypeId, value: crate::state::MembersId) {
        self.type_cold
            .declared_members
            .write(id, LinkSlot::Resolved(value));
    }

    /// The tsc-mutable `type.resolvedBaseTypes` assignment (57225,
    /// 57253, 57320-57332): interfaces re-assign and push, so this
    /// setter deliberately allows overwrite.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_resolved_base_types(
        &mut self,
        speculation_depth: u32,
        id: TypeId,
        value: impl Into<crate::state::SharedList<TypeId>>,
    ) {
        let _ = speculation_depth;
        self.type_cold
            .resolved_base_types
            .set(id, Some(value.into()));
    }

    /// `type.baseTypesResolved = true` (57244).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_base_types_resolved(&mut self, speculation_depth: u32, id: TypeId) {
        let _ = speculation_depth;
        self.type_cold.base_types_resolved.set(id, true);
    }

    /// getWriteTypeOfAccessors' links.writeType stamp (56800).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_write_type(&mut self, _speculation_depth: u32, id: SymbolId, value: TypeId) {
        self.symbol_cold
            .write_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: initialize the write type of a freshly synthesized
    /// property symbol.
    pub fn set_fresh_symbol_write_type(&mut self, id: SymbolId, value: TypeId) {
        self.symbol_cold
            .write_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// getResolvedMembersOrExportsOfSymbol's static-side cache (57763).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_resolved_exports(
        &mut self,
        id: SymbolId,
        value: Arc<tsc_binder::SymbolTable>,
    ) {
        self.symbol_cold
            .resolved_exports
            .write(id, LinkSlot::Resolved(value));
    }

    /// getBaseConstructorTypeOfClass's resolvedBaseConstructorType
    /// stamp (57154/57186 — the ??= writes).
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_resolved_base_constructor_type(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .resolved_base_constructor_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// createTupleTargetType's tupleLabelDeclaration stamp (61170).
    /// The sole caller initializes a freshly synthesized tuple member.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_symbol_tuple_label_declaration(
        &mut self,
        speculation_depth: u32,
        id: SymbolId,
        declaration: NodeId,
    ) {
        let _ = speculation_depth;
        let slot = self.symbol_cold.tuple_label_declaration.slot(id);
        assert!(slot.is_none(), "tuple label written twice for {id:?}");
        *slot = Some(declaration);
    }

    /// getSingleBaseForNonAugmentingSubtype's cachedEquivalentBaseType
    /// stamp (67713), guarded by IdenticalBaseTypeCalculated.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn ty_mut_cached_equivalent_base_type(&mut self, id: TypeId, value: TypeId) {
        let slot = self.type_cold.cached_equivalent_base_type.slot(id);
        assert!(
            slot.is_none(),
            "equivalent base type written twice for {id:?}"
        );
        *slot = Some(value);
    }

    /// The Err-unwind retraction for the members slot: tsc has no
    /// failure mode here (setStructuredTypeMembers always completes),
    /// so a partially-populated table left by a CheckAbort unwind
    /// must not be observable — the slot reverts to Vacant and a later
    /// query re-resolves.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn retract_type_members(&mut self, id: TypeId) {
        self.members_reset_epoch += 1;
        self.members_change_epoch += 1;
        let slot = &mut self.ty.slot(id).resolved_members;
        assert!(
            matches!(slot.get(), LinkSlot::Resolved(_)),
            "retract without a members write for {id:?}"
        );
        *slot = MembersSlot::default();
    }

    /// tsrs-native: Err-unwind retraction (tsc has no failure mode
    /// here). The declared-members twin of `retract_type_members`:
    /// the 5.9c staged publication (tsc resolveDeclaredMembers fills
    /// the type in place) parks the table before the signature/index
    /// walks; a CheckAbort unwind must leave the slot Vacant, not
    /// partial.
    pub fn retract_type_declared_members(&mut self, id: TypeId) {
        assert!(
            matches!(
                self.type_cold.declared_members.get(id),
                LinkSlot::Resolved(_)
            ),
            "retract without a declared-members write for {id:?}"
        );
        self.type_cold.declared_members.clear(id);
    }

    /// Store the mapper captured by a fresh deferred reference, if it has one.
    pub(crate) fn set_fresh_deferred_mapper(&mut self, id: TypeId, mapper: Option<MapperId>) {
        assert!(self.type_cold.deferred_mapper.get(id).is_none());
        if mapper.is_some() {
            self.type_cold.deferred_mapper.set(id, mapper);
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_parameter_default(&mut self, id: TypeId, value: TypeId) {
        // Defaults are lazily derived from declarations (or a targeted
        // parameter) and can be recomputed after candidate speculation.
        Self::write_value_slot(
            self.type_cold.type_parameter_default.slot(id),
            LinkSlot::Resolved(value),
        );
    }

    /// getDeclaredTypeOfTypeAlias's typeParameters stamp (57416).
    ///
    /// The list is immutable declaration shape, not candidate-local
    /// contextual state. A type alias instantiated while an overload
    /// candidate is being checked can immediately become part of a
    /// freshly allocated semantic type that survives the candidate
    /// transaction. Keep the parameter identities with that escaped
    /// type graph, just as `set_fresh_symbol_declared_type` keeps each
    /// parameter singleton. A later re-force after the surrounding
    /// declared-type cache was rolled back is an idempotent publication
    /// of the same list.
    /// tsrs-native: durable declaration-shape publication corresponding
    /// to tsc's ordinary links.typeParameters write.
    pub fn set_symbol_type_parameters(
        &mut self,
        _speculation_depth: u32,
        id: SymbolId,
        type_parameters: Vec<TypeId>,
    ) {
        let slot = self.symbol_cold.type_parameters.slot(id);
        match slot {
            Some(existing) => assert_eq!(
                *existing, type_parameters,
                "alias type parameters changed for {id:?}"
            ),
            None => *slot = Some(type_parameters),
        }
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    ///
    /// This is a durable pure memo, even while an overload candidate is
    /// speculative. `TypeId`s and their semantic inputs are immutable and
    /// append-only, so `keyof T` cannot acquire a candidate-dependent
    /// answer. Keeping the singleton also preserves tsc's object identity
    /// contract when the same index type is reached through two mappers
    /// (notably limited reverse-mapped constraints).
    pub fn set_type_resolved_index_type(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .resolved_index_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function. Like the ordinary
    /// index-type slot above, this is a durable memo over an immutable
    /// `TypeId`, not candidate-owned semantic state.
    pub fn set_type_resolved_string_index_type(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .resolved_string_index_type
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_unique_literal_filled_instantiation(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .unique_literal_filled_instantiation
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_permissive_instantiation(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .permissive_instantiation
            .write(id, LinkSlot::Resolved(value));
    }

    /// getRestrictiveInstantiation self-stamps its result (63825-63826),
    /// so a second write with the SAME value is tolerated.
    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_restrictive_instantiation(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: TypeId,
    ) {
        self.type_cold
            .restrictive_instantiation
            .write(id, LinkSlot::Resolved(value));
    }

    /// tsrs-native: Rust Links-table protocol for tsc's direct mutable
    /// links-field access; no standalone tsc function.
    pub fn set_type_members(
        &mut self,
        _speculation_depth: u32,
        id: TypeId,
        value: LinkSlot<crate::state::MembersId>,
    ) {
        let slot = &mut self.ty.slot(id).resolved_members;
        // setStructuredTypeMembers writes an empty table first as a
        // re-entrancy guard, then the real one (58333/58339) — allow
        // Resolved -> Resolved for that one tsc-shaped double write.
        // A lazy state reads as vacant here: the resolved members take
        // the slot (the lazy table's own code frees its record).
        match (slot.get(), &value) {
            (LinkSlot::Resolved(_), LinkSlot::Resolved(_)) => {
                self.members_change_epoch += 1;
                *slot = value.into();
            }
            _ => Self::write_members_slot(slot, value),
        }
    }

    fn write_members_slot(slot: &mut MembersSlot, next: LinkSlot<crate::state::MembersId>) {
        let mut value = slot.get();
        Self::write_slot(&mut value, next);
        *slot = value.into();
    }

    /// A lazy member table of `id` is being prepared: until it is ready
    /// (or given up) a recursive query of the type's members resolves the
    /// ordinary way.
    pub(crate) fn begin_type_lazy_members(&mut self, id: TypeId) {
        let slot = &mut self.ty.slot(id).resolved_members;
        assert!(
            *slot == MembersSlot::default(),
            "a lazy member table begun over {slot:?} for {id:?}"
        );
        *slot = MembersSlot(MembersSlot::PREPARING);
    }

    /// The prepared lazy member table of `id` is the checker's table
    /// `index`.
    pub(crate) fn set_type_lazy_members(&mut self, id: TypeId, index: u32) {
        let slot = &mut self.ty.slot(id).resolved_members;
        assert!(
            slot.lazy() == LazyMembers::Preparing,
            "a lazy member table published over {slot:?} for {id:?}"
        );
        *slot = MembersSlot::ready(index);
    }

    /// Give up the lazy member table of `id` - in preparation or ready -
    /// and leave the slot vacant. Members resolved meanwhile stay.
    pub(crate) fn end_type_lazy_members(&mut self, id: TypeId) {
        let slot = &mut self.ty.slot(id).resolved_members;
        if slot.lazy() != LazyMembers::None {
            *slot = MembersSlot::default();
        }
    }

    /// tsrs-native: fresh structured-type initialization.
    ///
    /// Initialize the resolved-member payload of a freshly allocated
    /// semantic type. This is object construction, not publication of
    /// a cold cache on a pre-existing type.
    pub fn set_fresh_type_members(&mut self, id: TypeId, value: LinkSlot<crate::state::MembersId>) {
        Self::write_members_slot(&mut self.ty.slot(id).resolved_members, value);
    }
}

impl LinksTables {
    pub(crate) fn add_omitted_memory_usage(&self, usage: &mut tsc_diagnostics::MemoryUsage) {
        for bases in self.type_cold.resolved_base_types.values.values().flatten() {
            let bytes = bases.heap_bytes_once(usage);
            usage.add("resolved base type lists", bases.len(), bytes, bytes);
        }
        usage.hash_map("memo: union properties", &self.union_property_cache);
        usage.hash_map(
            "memo: conditional instantiations",
            &self.conditional_instantiations.plain,
        );
        usage.hash_map(
            "memo: conditional instantiations",
            &self.conditional_instantiations.full,
        );
        usage.hash_map("memo: alias instantiations", &self.alias_instantiations);
    }
}

impl LinksTables {
    pub(crate) fn print_reserved_memory(&self, label: &str) -> usize {
        crate::memory::print_reserved_vec(label, "links_type", &self.ty.records)
            + crate::memory::print_reserved_vec(
                label,
                "links_transient_symbol",
                &self.transient_symbols,
            )
    }
}

#[cfg(test)]
#[path = "../tests/unit/links/tests.rs"]
mod tests;

#[cfg(test)]
mod sparse_tests {
    use super::*;

    #[test]
    fn sparse_flags_keep_false_absence_and_full_identity_bounds() {
        let mut flags = SparseFlag::<SymbolId>::default();
        let low = SymbolId::new(0);
        let high = SymbolId::new(u32::MAX - 1);
        assert!(!flags.get(low));
        assert!(!flags.get(high));
        flags.set(high, true);
        flags.set(high, true);
        assert!(flags.get(high));
        assert!(!flags.get(low));
        assert_eq!(flags.memory_usage().0, 1);
        flags.set(low, false);
        assert!(flags.get(high));
        flags.set(high, false);
        assert!(!flags.get(high));
        assert_eq!(flags.memory_usage().0, 0);
        flags.set(low, true);
        flags.clear(low);
        assert!(!flags.get(low));
    }

    #[test]
    fn sparse_memo_states_match_the_original_writer_at_identity_bounds() {
        let initial = debug_resolving_open();
        for index in [0, 1, u32::MAX - 2, u32::MAX - 1] {
            let key = SymbolId::new(index);
            let value = TypeId::new(index);
            let mut memo = SparseMemo::<SymbolId, TypeId>::default();
            let mut original = LinkSlot::Vacant;
            assert_eq!(memo.get(key), LinkSlot::Vacant);
            assert_eq!(memo.resolved(key), None);
            assert!(!memo.is_resolving(key));
            for next in [
                LinkSlot::Vacant,
                LinkSlot::Resolving,
                LinkSlot::Resolving,
                LinkSlot::Resolved(value),
                LinkSlot::Resolving,
                LinkSlot::Resolved(TypeId::new(7)),
                LinkSlot::Vacant,
                LinkSlot::Resolved(value),
                LinkSlot::Vacant,
            ] {
                LinksTables::write_slot(&mut original, next.clone());
                memo.write(key, next);
                assert_eq!(memo.get(key), original);
                assert_eq!(memo.resolved(key), original.resolved());
                assert_eq!(memo.is_resolving(key), original.is_resolving());
            }
            assert_eq!(memo.memory_usage().0, 0);
        }
        assert_eq!(debug_resolving_open(), initial);
        assert_eq!(std::mem::size_of::<(SymbolId, Option<TypeId>)>(), 8);
    }

    #[test]
    fn sparse_memo_raw_replacements_and_arc_reads_keep_their_meaning() {
        let mut memo = SparseMemo::<SymbolId, Arc<tsc_binder::SymbolTable>>::default();
        let key = SymbolId::new(u32::MAX - 1);
        let other = SymbolId::new(0);
        let table = Arc::new(tsc_binder::SymbolTable::default());
        assert_eq!(memo.replace(key, LinkSlot::Resolving), LinkSlot::Vacant);
        assert!(memo.is_resolving(key));
        assert_eq!(
            memo.replace(key, LinkSlot::Resolved(table.clone())),
            LinkSlot::Resolving
        );
        assert_eq!(Arc::strong_count(&table), 2);
        assert!(!memo.is_resolving(key));
        assert_eq!(Arc::strong_count(&table), 2);
        assert!(Arc::ptr_eq(&memo.resolved(key).unwrap(), &table));
        assert_eq!(Arc::strong_count(&table), 2);
        assert_eq!(memo.get(other), LinkSlot::Vacant);
        memo.clear(key);
        assert_eq!(memo.get(key), LinkSlot::Vacant);
        assert_eq!(Arc::strong_count(&table), 1);
        assert_eq!(
            std::mem::size_of::<(SymbolId, Option<Arc<tsc_binder::SymbolTable>>)>(),
            16
        );
    }

    #[test]
    fn sparse_optional_distinguishes_absent_computed_none_and_integer_bounds() {
        let key = SymbolId::new(u32::MAX - 1);
        let mut targets = SparseOptional::<SymbolId, Option<SymbolId>>::default();
        assert_eq!(targets.get(key), None);
        targets.set(key, Some(None));
        assert_eq!(targets.get(key), Some(None));
        targets.set(key, Some(Some(key)));
        assert_eq!(targets.get(key), Some(Some(key)));
        targets.set(key, None);
        assert_eq!(targets.get(key), None);
        let mut positions = SparseOptional::<SymbolId, i64>::default();
        for value in [i64::MIN, i64::MAX, -1, 0, 1] {
            positions.set(key, Some(value));
            assert_eq!(positions.get(key), Some(value));
            assert_eq!(positions.get(SymbolId::new(0)), None);
        }
        positions.set(key, None);
        assert_eq!(positions.get(key), None);
        assert_eq!(positions.memory_usage().0, 0);
    }
}
