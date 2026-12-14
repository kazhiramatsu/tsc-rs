use std::hash::{Hash, Hasher};

use hashbrown::hash_table::{Entry, HashTable};
use rustc_hash::FxHasher;
use smallvec::SmallVec;
use tsc_store::InlineOrBox;
use tsc_types::{EscapedName, JsStr, JsString, SymbolId};

/// A key of a symbol table: a name, or an already escaped text, which is
/// interned verbatim (a text no symbol carries then misses in the table).
/// Lookups by name cost an id comparison; prefer them on hot paths.
pub trait NameKey {
    fn name(self) -> EscapedName;
}

impl NameKey for EscapedName {
    fn name(self) -> EscapedName {
        self
    }
}

impl NameKey for &EscapedName {
    fn name(self) -> EscapedName {
        *self
    }
}

impl NameKey for &str {
    #[cfg_attr(feature = "perf-counters", track_caller)]
    fn name(self) -> EscapedName {
        tsc_types::perf::name_site(std::panic::Location::caller());
        tsc_types::perf::bump(tsc_types::perf::PerfCounter::NamesTextKeyLookups);
        EscapedName::from_escaped_text(JsStr::from(self))
    }
}

impl NameKey for &String {
    #[cfg_attr(feature = "perf-counters", track_caller)]
    fn name(self) -> EscapedName {
        tsc_types::perf::name_site(std::panic::Location::caller());
        tsc_types::perf::bump(tsc_types::perf::PerfCounter::NamesTextKeyLookups);
        EscapedName::from_escaped_text(JsStr::from(self))
    }
}

impl NameKey for JsStr<'_> {
    #[cfg_attr(feature = "perf-counters", track_caller)]
    fn name(self) -> EscapedName {
        tsc_types::perf::name_site(std::panic::Location::caller());
        tsc_types::perf::bump(tsc_types::perf::PerfCounter::NamesTextKeyLookups);
        EscapedName::from_escaped_text(self)
    }
}

impl NameKey for &JsString {
    #[cfg_attr(feature = "perf-counters", track_caller)]
    fn name(self) -> EscapedName {
        tsc_types::perf::name_site(std::panic::Location::caller());
        tsc_types::perf::bump(tsc_types::perf::PerfCounter::NamesTextKeyLookups);
        EscapedName::from_escaped_text(self.as_js())
    }
}

/// Ordered escaped-name identity storage. Only canonical JavaScript strings
/// can cross the public query boundary; byte borrowing is an internal detail.
/// In particular, arbitrary noncanonical WTF-8 bytes cannot silently miss.
#[derive(Clone)]
pub struct SymbolTable(TableStorage);

/// Most nonempty scopes have just one or two entries. A repeated key
/// denotes one entry: only the first value is live in that case. The
/// second key can change only here, as callers can mutate values alone.
#[derive(Clone)]
enum TableStorage {
    Inline([(EscapedName, SymbolId); 2]),
    Map(Option<Box<SymbolMap>>),
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<SymbolTable>() == 16);

impl Default for SymbolTable {
    fn default() -> Self {
        Self(TableStorage::Map(None))
    }
}

impl std::fmt::Debug for SymbolTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SymbolTable(")?;
        if matches!(self.0, TableStorage::Map(None)) {
            f.write_str("None")?;
        } else {
            f.write_str("Some(")?;
            f.debug_map().entries(self.iter()).finish()?;
            f.write_str(")")?;
        }
        f.write_str(")")
    }
}

/// The locals of a scope that has locals and no entry: a bound file keeps
/// only the tables with entries ([`crate::BindData::locals`]).
pub static EMPTY_SYMBOL_TABLE: SymbolTable = SymbolTable(TableStorage::Map(None));

/// An insertion-ordered name -> symbol map: the entries in one vector and,
/// once the map has [`INDEXED_FROM`] entries, a boxed hash table of their
/// positions, hashed by the name's id. An entry costs its 8 bytes plus about
/// five bytes of index, where an `IndexMap` also keeps every entry's hash and
/// indexes it by `usize` (about 60 bytes). A checker builds such a table for
/// every class or interface instantiation, including the inherited members,
/// so a large program holds millions of entries; most maps are small, and a
/// small one uses a fingerprint to reject misses before scanning its entries.
///
/// An explicitly reserved map can still keep [`INLINE_ENTRIES`] entries
/// without a separate vector. An unreserved table stays inline until it
/// grows beyond this size.
#[derive(Default)]
struct SymbolMap {
    entries: EntryVec,
    positions: InlineOrBox<HashTable<u32>>,
}

// A copy's vector holds exactly its entries, as a `Vec`'s copy does (the
// small vector's own `clone` rounds the size up to a power of two).
impl Clone for SymbolMap {
    fn clone(&self) -> Self {
        let mut entries = EntryVec::new();
        if self.entries.len() > INLINE_ENTRIES {
            entries.reserve_exact(self.entries.len());
        }
        entries.extend_from_slice(&self.entries);
        Self {
            entries,
            positions: self.positions.clone(),
        }
    }
}

/// The entries a map holds without a vector of its own. Two entries take the
/// sixteen bytes a vector's pointer and length take, so the map keeps its
/// size (asserted below).
const INLINE_ENTRIES: usize = 2;
type EntryVec = SmallVec<[(EscapedName, SymbolId); INLINE_ENTRIES]>;

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<SymbolMap>() == 32);

/// The size from which a map indexes its entries; a smaller one is scanned
/// (a name is a 4-byte id, so a scan is a few compares).
const INDEXED_FROM: usize = 9;

fn hash_name(name: EscapedName) -> u64 {
    let mut hasher = FxHasher::default();
    name.index().hash(&mut hasher);
    hasher.finish()
}

/// One bit per name, with the last lane folded into its neighbor to fit the
/// tagged word. Exact comparisons resolve collisions.
#[inline]
fn name_bit(name: EscapedName) -> usize {
    let index = name.index() as usize;
    let lane = (index ^ (index >> 6)) & (usize::BITS as usize - 1);
    1 << lane.min(usize::BITS as usize - 2)
}

#[inline]
fn find_unindexed(
    entries: &[(EscapedName, SymbolId)],
    bits: usize,
    name: EscapedName,
) -> Option<usize> {
    match entries {
        [] => None,
        [(first, _)] => (*first == name).then_some(0),
        [(first, _), (second, _)] => {
            if *first == name {
                Some(0)
            } else {
                (*second == name).then_some(1)
            }
        }
        _ if bits & name_bit(name) == 0 => None,
        _ => entries.iter().position(|(candidate, _)| *candidate == name),
    }
}

impl SymbolMap {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Room in the entries for `additional` more, asked for in advance: at
    /// least four slots, at least twice the present ones, and what was asked
    /// for — the vector a `Vec` would have reserved.
    fn reserve_entries(&mut self, additional: usize) {
        let required = self.entries.len() + additional;
        let capacity = self.entries.capacity();
        if required > capacity {
            let target = required.max(capacity * 2).max(4);
            self.entries.reserve_exact(target - self.entries.len());
        }
    }

    fn reserve(&mut self, additional: usize) {
        self.reserve_entries(additional);
        if let Some(positions) = self.positions.as_boxed_mut() {
            let entries = self.entries.as_slice();
            positions.reserve(additional, |&position| {
                hash_name(entries[position as usize].0)
            });
        }
    }

    /// Index the entries (the map reached [`INDEXED_FROM`] entries).
    fn index(&mut self) {
        let entries = self.entries.as_slice();
        let mut positions = HashTable::with_capacity(entries.len());
        for (position, (name, _)) in entries.iter().enumerate() {
            positions.insert_unique(hash_name(*name), position as u32, |&position| {
                hash_name(entries[position as usize].0)
            });
        }
        self.positions = InlineOrBox::boxed(positions);
    }

    /// The entry of `name` and its position. A read decides once whether the
    /// entries live in the map or in a vector, here.
    #[inline]
    fn find(&self, name: EscapedName) -> Option<(usize, &(EscapedName, SymbolId))> {
        let entries = self.entries.as_slice();
        let position = match self.positions.inline_bits() {
            Some(bits) => find_unindexed(entries, bits, name),
            None => self
                .positions
                .as_boxed()
                .unwrap()
                .find(hash_name(name), |&position| {
                    entries[position as usize].0 == name
                })
                .map(|&position| position as usize),
        }?;
        Some((position, &entries[position]))
    }

    fn position(&self, name: EscapedName) -> Option<usize> {
        self.find(name).map(|(position, _)| position)
    }

    /// Append in insertion order to a map without an index (`bits` are its
    /// name bits) and build the index at the usual threshold.
    fn append_unindexed(&mut self, bits: usize, name: EscapedName, value: SymbolId) {
        // A full vector grows to the next power of two: four slots after
        // the two inline entries, then doubling.
        self.entries.push((name, value));
        if self.entries.len() >= INDEXED_FROM {
            self.index();
        } else {
            self.positions = InlineOrBox::inline(bits | name_bit(name));
        }
    }

    fn insert_absent(&mut self, name: EscapedName, value: SymbolId) {
        debug_assert!(self.find(name).is_none());
        if let Some(bits) = self.positions.inline_bits() {
            self.append_unindexed(bits, name, value);
            return;
        }
        let positions = self.positions.as_boxed_mut().unwrap();
        let entries = self.entries.as_slice();
        let position = u32::try_from(entries.len()).expect("symbol table size");
        positions.insert_unique(hash_name(name), position, |&position| {
            hash_name(entries[position as usize].0)
        });
        self.entries.push((name, value));
    }

    /// Insert or replace; a replaced entry keeps its position, as in a
    /// JavaScript `Map`.
    fn insert(&mut self, name: EscapedName, value: SymbolId) -> Option<SymbolId> {
        if let Some(bits) = self.positions.inline_bits() {
            if let Some(position) = find_unindexed(&self.entries, bits, name) {
                return Some(std::mem::replace(&mut self.entries[position].1, value));
            }
            self.append_unindexed(bits, name, value);
            return None;
        }
        let positions = self.positions.as_boxed_mut().unwrap();
        let entries = self.entries.as_slice();
        let entry = positions.entry(
            hash_name(name),
            |&position| entries[position as usize].0 == name,
            |&position| hash_name(entries[position as usize].0),
        );
        match entry {
            Entry::Occupied(slot) => {
                let position = *slot.get() as usize;
                Some(std::mem::replace(&mut self.entries[position].1, value))
            }
            Entry::Vacant(slot) => {
                let position = u32::try_from(self.entries.len()).expect("symbol table size");
                slot.insert(position);
                // Only the entries grow here: the index names the new
                // position already and is not rehashed before the entry
                // exists.
                self.entries.push((name, value));
                None
            }
        }
    }

    /// Remove an entry and close the gap, keeping the others in order.
    fn shift_remove(&mut self, name: EscapedName) -> Option<SymbolId> {
        let position = self.position(name)?;
        if let Some(positions) = self.positions.as_boxed_mut() {
            let removed = position as u32;
            positions
                .find_entry(hash_name(name), |&candidate| candidate == removed)
                .ok()?
                .remove();
            for candidate in positions.iter_mut() {
                if *candidate > removed {
                    *candidate -= 1;
                }
            }
        }
        Some(self.entries.remove(position).1)
    }
}

// Equality is independent of insertion order and storage.
impl PartialEq for SymbolTable {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .iter()
                .all(|(name, symbol)| other.get(name) == Some(symbol))
    }
}

type Entries<'a> = std::slice::Iter<'a, (EscapedName, SymbolId)>;
type EntriesMut<'a> = std::slice::IterMut<'a, (EscapedName, SymbolId)>;
/// In-order `(name, symbol)` pairs.
pub type Iter<'a> =
    std::iter::Map<Entries<'a>, fn(&'a (EscapedName, SymbolId)) -> (&'a EscapedName, &'a SymbolId)>;
pub type IterMut<'a> = std::iter::Map<
    EntriesMut<'a>,
    fn(&'a mut (EscapedName, SymbolId)) -> (&'a EscapedName, &'a mut SymbolId),
>;
pub type Keys<'a> = std::iter::Map<Entries<'a>, fn(&'a (EscapedName, SymbolId)) -> &'a EscapedName>;
pub type Values<'a> = std::iter::Map<Entries<'a>, fn(&'a (EscapedName, SymbolId)) -> &'a SymbolId>;
pub type ValuesMut<'a> =
    std::iter::Map<EntriesMut<'a>, fn(&'a mut (EscapedName, SymbolId)) -> &'a mut SymbolId>;
pub type IntoIter = smallvec::IntoIter<[(EscapedName, SymbolId); INLINE_ENTRIES]>;

/// Classifiable names in insertion order. An escaped name is already
/// a four-byte identity. Keep that identity directly in the hash table
/// as well as the vector, so neither cached hashes nor offsets are needed.
#[derive(Clone, Default)]
pub struct EscapedNameSet {
    names: Vec<EscapedName>,
    index: HashTable<EscapedName>,
}

impl EscapedNameSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn reserve(&mut self, additional: usize) {
        self.names.reserve(additional);
        self.index.reserve(additional, |&name| hash_name(name));
    }

    pub fn insert(&mut self, name: EscapedName) -> bool {
        match self
            .index
            .entry(hash_name(name), |&x| x == name, |&x| hash_name(x))
        {
            Entry::Occupied(_) => false,
            Entry::Vacant(slot) => {
                self.names.push(name);
                slot.insert(name);
                true
            }
        }
    }

    pub fn contains(&self, name: impl NameKey) -> bool {
        let name = name.name();
        self.index.find(hash_name(name), |&x| x == name).is_some()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, EscapedName> {
        self.names.iter()
    }
}

impl PartialEq for EscapedNameSet {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|name| other.contains(name))
    }
}

impl std::fmt::Debug for EscapedNameSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EscapedNameSet(")?;
        f.debug_set().entries(self.iter()).finish()?;
        f.write_str(")")
    }
}

impl IntoIterator for EscapedNameSet {
    type Item = EscapedName;
    type IntoIter = std::vec::IntoIter<EscapedName>;
    fn into_iter(self) -> Self::IntoIter {
        self.names.into_iter()
    }
}

impl SymbolTable {
    /// Bytes this table owns on the heap, for memory accounting.
    pub fn heap_bytes(&self) -> usize {
        let TableStorage::Map(Some(map)) = &self.0 else {
            return 0;
        };
        let vector = if map.entries.spilled() {
            map.entries.capacity() * std::mem::size_of::<(EscapedName, SymbolId)>()
        } else {
            0
        };
        std::mem::size_of::<SymbolMap>()
            + vector
            + map.positions.as_boxed().map_or(0, |positions| {
                std::mem::size_of::<HashTable<u32>>()
                    + positions.capacity() * (std::mem::size_of::<u32>() + 1)
            })
    }

    pub fn new() -> Self {
        Self::default()
    }
    #[inline]
    fn entries(&self) -> &[(EscapedName, SymbolId)] {
        match &self.0 {
            TableStorage::Inline(pair) => &pair[..1 + usize::from(pair[0].0 != pair[1].0)],
            TableStorage::Map(Some(map)) => &map.entries,
            TableStorage::Map(None) => &[],
        }
    }

    fn entries_mut(&mut self) -> &mut [(EscapedName, SymbolId)] {
        match &mut self.0 {
            TableStorage::Inline(pair) => {
                let len = 1 + usize::from(pair[0].0 != pair[1].0);
                &mut pair[..len]
            }
            TableStorage::Map(map) => &mut map.get_or_insert_with(Box::default).entries,
        }
    }

    fn map_mut(&mut self) -> &mut SymbolMap {
        if let TableStorage::Inline(pair) = self.0 {
            let len = 1 + usize::from(pair[0].0 != pair[1].0);
            self.0 = TableStorage::Map(Some(Box::new(SymbolMap {
                entries: EntryVec::from_slice(&pair[..len]),
                positions: InlineOrBox::inline(name_bit(pair[0].0) | name_bit(pair[1].0)),
            })));
        }
        let TableStorage::Map(map) = &mut self.0 else {
            unreachable!()
        };
        map.get_or_insert_with(Box::default)
    }

    pub fn len(&self) -> usize {
        match &self.0 {
            TableStorage::Inline([a, b]) => 1 + usize::from(a.0 != b.0),
            TableStorage::Map(map) => map.as_deref().map_or(0, SymbolMap::len),
        }
    }
    pub fn is_empty(&self) -> bool {
        match &self.0 {
            TableStorage::Inline(_) => false,
            TableStorage::Map(map) => map.as_deref().is_none_or(SymbolMap::is_empty),
        }
    }
    pub fn clear(&mut self) {
        self.0 = TableStorage::Map(None);
    }

    /// A hint before the binder declares a list of members. A short
    /// list fits a fresh table, and an existing table can grow on
    /// demand if the declarations actually introduce new names.
    pub(crate) fn reserve_declarations(&mut self, count: usize) {
        if count > INLINE_ENTRIES {
            self.reserve(count);
        }
    }

    pub fn reserve(&mut self, additional: usize) {
        if additional > 0
            && !(matches!(self.0, TableStorage::Inline(_)) && additional == 1 && self.len() == 1)
        {
            self.map_mut().reserve(additional);
        }
    }

    #[inline]
    pub fn get(&self, key: impl NameKey) -> Option<&SymbolId> {
        self.get_full(key).map(|(_, _, value)| value)
    }

    pub fn get_mut(&mut self, key: impl NameKey) -> Option<&mut SymbolId> {
        match &mut self.0 {
            TableStorage::Inline([first, second]) => {
                let name = key.name();
                if name == first.0 {
                    Some(&mut first.1)
                } else if name == second.0 {
                    Some(&mut second.1)
                } else {
                    None
                }
            }
            TableStorage::Map(map) => {
                let map = map.as_deref_mut()?;
                let position = map.position(key.name())?;
                Some(&mut map.entries[position].1)
            }
        }
    }

    pub fn contains_key(&self, key: impl NameKey) -> bool {
        self.get(key).is_some()
    }

    pub fn shift_remove(&mut self, key: impl NameKey) -> Option<SymbolId> {
        match &mut self.0 {
            TableStorage::Map(map) => map.as_deref_mut()?.shift_remove(key.name()),
            TableStorage::Inline([a, b]) => {
                let name = key.name();
                if name == a.0 {
                    let value = a.1;
                    if a.0 == b.0 {
                        // An emptied map still interns text keys until clear().
                        self.0 = TableStorage::Map(Some(Box::default()));
                    } else {
                        *a = *b;
                    }
                    Some(value)
                } else if name == b.0 {
                    let value = b.1;
                    *b = *a;
                    Some(value)
                } else {
                    None
                }
            }
        }
    }

    #[inline]
    pub fn get_full(&self, key: impl NameKey) -> Option<(usize, &EscapedName, &SymbolId)> {
        match &self.0 {
            TableStorage::Map(map) => {
                let (position, (name, symbol)) = map.as_deref()?.find(key.name())?;
                Some((position, name, symbol))
            }
            TableStorage::Inline([first, second]) => {
                let name = key.name();
                if name == first.0 {
                    Some((0, &first.0, &first.1))
                } else if name == second.0 {
                    Some((1, &second.0, &second.1))
                } else {
                    None
                }
            }
        }
    }

    pub fn get_index(&self, index: usize) -> Option<(&EscapedName, &SymbolId)> {
        self.entries()
            .get(index)
            .map(|(name, symbol)| (name, symbol))
    }

    pub fn insert(&mut self, key: EscapedName, value: SymbolId) -> Option<SymbolId> {
        match &mut self.0 {
            TableStorage::Map(Some(map)) => return map.insert(key, value),
            TableStorage::Inline([a, _]) if a.0 == key => {
                return Some(std::mem::replace(&mut a.1, value));
            }
            TableStorage::Inline([_, b]) if b.0 == key => {
                return Some(std::mem::replace(&mut b.1, value));
            }
            _ => {}
        }
        self.insert_absent(key, value);
        None
    }

    /// Insert after a miss in this table, with no intervening table writes.
    pub(crate) fn insert_absent(&mut self, key: EscapedName, value: SymbolId) {
        debug_assert!(self.get(key).is_none());
        match &mut self.0 {
            TableStorage::Map(None) => self.0 = TableStorage::Inline([(key, value); 2]),
            TableStorage::Inline([first, second]) if first.0 == second.0 => *second = (key, value),
            TableStorage::Map(Some(map)) => map.insert_absent(key, value),
            TableStorage::Inline(_) => self.map_mut().insert_absent(key, value),
        }
    }

    pub fn iter(&self) -> Iter<'_> {
        self.entries().iter().map(|(name, symbol)| (name, symbol))
    }
    pub fn iter_mut(&mut self) -> IterMut<'_> {
        self.entries_mut()
            .iter_mut()
            .map(|(name, symbol)| (&*name, symbol))
    }
    pub fn keys(&self) -> Keys<'_> {
        self.entries().iter().map(|(name, _)| name)
    }
    pub fn values(&self) -> Values<'_> {
        self.entries().iter().map(|(_, symbol)| symbol)
    }
    pub fn values_mut(&mut self) -> ValuesMut<'_> {
        self.entries_mut().iter_mut().map(|(_, symbol)| symbol)
    }
}

impl FromIterator<(EscapedName, SymbolId)> for SymbolTable {
    fn from_iter<T: IntoIterator<Item = (EscapedName, SymbolId)>>(iter: T) -> Self {
        let mut table = Self::default();
        table.extend(iter);
        table
    }
}

impl Extend<(EscapedName, SymbolId)> for SymbolTable {
    fn extend<T: IntoIterator<Item = (EscapedName, SymbolId)>>(&mut self, iter: T) {
        let mut iter = iter.into_iter().peekable();
        if iter.peek().is_some() {
            let additional = iter.size_hint().0;
            if additional > INLINE_ENTRIES.saturating_sub(self.len()) {
                self.reserve(additional);
            }
            for (name, symbol) in iter {
                self.insert(name, symbol);
            }
        }
    }
}

impl IntoIterator for SymbolTable {
    type Item = (EscapedName, SymbolId);
    type IntoIter = IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        match self.0 {
            TableStorage::Inline(pair) => {
                let len = 1 + usize::from(pair[0].0 != pair[1].0);
                EntryVec::from_slice(&pair[..len]).into_iter()
            }
            TableStorage::Map(Some(map)) => map.entries.into_iter(),
            TableStorage::Map(None) => EntryVec::new().into_iter(),
        }
    }
}

impl<'a> IntoIterator for &'a SymbolTable {
    type Item = (&'a EscapedName, &'a SymbolId);
    type IntoIter = Iter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut SymbolTable {
    type Item = (&'a EscapedName, &'a mut SymbolId);
    type IntoIter = IterMut<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl<Q: NameKey> std::ops::Index<Q> for SymbolTable {
    type Output = SymbolId;
    fn index(&self, key: Q) -> &Self::Output {
        self.get(key).expect("symbol table key exists")
    }
}

impl EscapedNameSet {
    /// Entry storage plus the hash table, including its control bytes.
    pub fn memory_usage(&self) -> (usize, usize, usize) {
        let size = std::mem::size_of::<EscapedName>();
        let table = self.index.allocation_size();
        let controls = table.saturating_sub(self.index.num_buckets() * size);
        (
            self.len(),
            self.len() * 2 * size + controls,
            self.names.capacity() * size + table,
        )
    }
}
