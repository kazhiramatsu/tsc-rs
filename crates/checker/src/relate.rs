//! Relation engine scaffolding (m3-types-relations-steps.md stage 4.4,
//! checker-key-functions §1.5, greenfield §4.7).
//!
//! Five relations, one cache each, never shared. tsc's sixth map
//! `enumRelation` (47455) is symbol-pair keyed and consumed only by
//! isEnumTypeRelatedTo — deliberately NOT a RelationKind. Relation
//! cache keys carry NO alias context (getAliasId belongs to
//! unionOfUnionTypes keys; greenfield §4.7 misstates this — the source
//! is authoritative).
//!
//! The engine body (isTypeRelatedTo/checkTypeRelatedTo/isRelatedTo/
//! recursiveTypeRelatedTo) is stage 4.5; structuredTypeRelatedTo is
//! stage 4.6.

use rustc_hash::FxHashMap as HashMap;
use std::sync::Arc;

use tsc_binder::SymbolId;
use tsc_syntax::SyntaxKind;
use tsc_types::{
    IntersectionState, ObjectFlags, RelationComparisonResult, SymbolFlags, TypeFlags, TypeId,
};

use crate::evaluate::EvalValue;
use crate::state::{CheckResult, CheckerState};

/// checker-key §1.5: the five relations (tsc's five checker-scope
/// relation maps at 47450-47454).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RelationKind {
    Identity,
    Subtype,
    StrictSubtype,
    Assignable,
    Comparable,
}

impl RelationKind {
    pub const ALL: [RelationKind; 5] = [
        RelationKind::Identity,
        RelationKind::Subtype,
        RelationKind::StrictSubtype,
        RelationKind::Assignable,
        RelationKind::Comparable,
    ];

    /// tsrs-native: closed-enum index used by Rust's RelationCaches
    /// fixed array; tsc closes over distinct cache variables.
    pub const fn cache_index(self) -> usize {
        match self {
            RelationKind::Identity => 0,
            RelationKind::Subtype => 1,
            RelationKind::StrictSubtype => 2,
            RelationKind::Assignable => 3,
            RelationKind::Comparable => 4,
        }
    }
}

/// One relation's verdict cache. Small pairs use an injective 58-bit key;
/// the six result bits share its slot. Other pairs keep their full key.
#[derive(Debug, Default)]
pub struct RelationCache {
    recent: RecentPairs,
    pairs: hashbrown::HashTable<u64>,
    wide_pairs: HashMap<(u32, u32, i32), RelationComparisonResult>,
    generics: HashMap<Arc<str>, RelationComparisonResult>,
}

/// A front for compact pairs, including misses. A failed initial
/// object-pair probe is often repeated immediately by the full relation.
/// Each cache belongs to just one relation and one checker.
const RECENT_PAIRS: usize = 512;
type PairProbe = (u64, Option<RelationComparisonResult>);

#[derive(Debug)]
struct RecentPairs {
    slots: Box<[PairProbe; RECENT_PAIRS]>,
}

impl Default for RecentPairs {
    fn default() -> Self {
        // A compact key has at most 58 bits.
        Self {
            slots: Box::new([(u64::MAX, None); RECENT_PAIRS]),
        }
    }
}

const RESULT_BITS: u32 = 6;
const RESULT_MASK: u64 = (1 << RESULT_BITS) - 1;

#[inline]
fn packed_pair(source: u32, target: u32, intersection: i32) -> Option<u64> {
    (source < 1 << 28 && target < 1 << 28 && (0..4).contains(&intersection))
        .then_some(u64::from(source) | (u64::from(target) << 28) | ((intersection as u64) << 56))
}

#[inline]
fn pair_hash(key: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    key.hash(&mut hasher);
    hasher.finish()
}

#[inline]
fn pair_result(slot: u64) -> RelationComparisonResult {
    RelationComparisonResult::from_bits((slot & RESULT_MASK) as i32)
}

impl RelationCache {
    #[inline]
    pub fn get(&self, key: &RelationKey) -> Option<RelationComparisonResult> {
        match key {
            RelationKey::Pair {
                source,
                target,
                intersection,
            } => self.get_canonical(&CanonicalRelationKey::pair(*source, *target, *intersection)),
            RelationKey::Generic(text) => self.get_generic(text),
        }
    }

    /// Only the exact key hits. A collision just repeats the authoritative
    /// table read. The only mutations go through insert_canonical, which
    /// updates the slot on both a first insert and a replacement.
    #[inline]
    pub(crate) fn probe_canonical(
        &mut self,
        key: &CanonicalRelationKey,
    ) -> Option<RelationComparisonResult> {
        let CanonicalRelationKey::Compact(bits) = *key else {
            return self.get_canonical(key);
        };
        let hash = pair_hash(bits);
        let index = hash as usize % RECENT_PAIRS;
        let (saved, answer) = self.recent.slots[index];
        if bits == saved {
            debug_assert_eq!(answer, self.get_canonical(key));
            return answer;
        }
        let answer = self.get_compact(bits, hash);
        self.recent.slots[index] = (bits, answer);
        answer
    }

    #[inline]
    pub(crate) fn get_canonical(
        &self,
        key: &CanonicalRelationKey,
    ) -> Option<RelationComparisonResult> {
        match key {
            CanonicalRelationKey::Compact(key) => self.get_compact(*key, pair_hash(*key)),
            CanonicalRelationKey::Wide(pair) => self.wide_pairs.get(pair).copied(),
            CanonicalRelationKey::Generic(text) => self.get_generic(text),
        }
    }

    // A miss in the recent pairs has both the complete integer key and
    // its hash in hand. Reuse them for the main table. Nonstandard result
    // bits can put even a compact key in the wide table.
    #[inline(never)]
    fn get_compact(&self, key: u64, hash: u64) -> Option<RelationComparisonResult> {
        if let Some(&slot) = self.pairs.find(hash, |&slot| slot >> RESULT_BITS == key) {
            return Some(pair_result(slot));
        }
        if self.wide_pairs.is_empty() {
            return None;
        }
        self.wide_pairs.get(&unpack_pair(key)).copied()
    }

    // Keep string hashing/equality and its frame off the integer-pair hit.
    #[inline(never)]
    fn get_generic(&self, text: &str) -> Option<RelationComparisonResult> {
        self.generics.get(text).copied()
    }

    #[inline]
    pub fn insert(
        &mut self,
        key: RelationKey,
        value: RelationComparisonResult,
    ) -> Option<RelationComparisonResult> {
        let key = match key {
            RelationKey::Pair {
                source,
                target,
                intersection,
            } => CanonicalRelationKey::pair(source, target, intersection),
            RelationKey::Generic(text) => CanonicalRelationKey::Generic(text),
        };
        self.insert_canonical(key, value)
    }

    #[inline(always)]
    pub(crate) fn insert_canonical(
        &mut self,
        key: CanonicalRelationKey,
        value: RelationComparisonResult,
    ) -> Option<RelationComparisonResult> {
        match key {
            CanonicalRelationKey::Compact(key) => {
                let hash = pair_hash(key);
                self.recent.slots[hash as usize % RECENT_PAIRS] = (key, Some(value));
                if (0..=RESULT_MASK as i32).contains(&value.bits()) {
                    // Preserve even values constructed with nonstandard result bits:
                    // those use the full table and may be replaced by a packed value.
                    let previous = if self.wide_pairs.is_empty() {
                        None
                    } else {
                        self.wide_pairs.remove(&unpack_pair(key))
                    };
                    let entry = self.pairs.entry(
                        hash,
                        |&slot| slot >> RESULT_BITS == key,
                        |&slot| pair_hash(slot >> RESULT_BITS),
                    );
                    let slot = (key << RESULT_BITS) | value.bits() as u64;
                    return match entry {
                        hashbrown::hash_table::Entry::Occupied(mut entry) => {
                            Some(pair_result(std::mem::replace(entry.get_mut(), slot)))
                        }
                        hashbrown::hash_table::Entry::Vacant(entry) => {
                            entry.insert(slot);
                            previous
                        }
                    };
                }
                let previous = self
                    .pairs
                    .find_entry(hash, |&slot| slot >> RESULT_BITS == key)
                    .ok()
                    .map(|entry| pair_result(entry.remove().0));
                self.wide_pairs.insert(unpack_pair(key), value).or(previous)
            }
            CanonicalRelationKey::Wide(pair) => {
                debug_assert!(packed_pair(pair.0, pair.1, pair.2).is_none());
                self.wide_pairs.insert(pair, value)
            }
            CanonicalRelationKey::Generic(text) => self.insert_generic(text, value),
        }
    }

    #[inline(never)]
    fn insert_generic(
        &mut self,
        text: Arc<str>,
        value: RelationComparisonResult,
    ) -> Option<RelationComparisonResult> {
        self.generics.insert(text, value)
    }

    pub fn contains_key(&self, key: &RelationKey) -> bool {
        self.get(key).is_some()
    }
    pub fn len(&self) -> usize {
        self.pairs.len() + self.wide_pairs.len() + self.generics.len()
    }
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty() && self.wide_pairs.is_empty() && self.generics.is_empty()
    }
    pub fn values(&self) -> impl Iterator<Item = RelationComparisonResult> + '_ {
        self.pairs
            .iter()
            .copied()
            .map(pair_result)
            .chain(self.wide_pairs.values().copied())
            .chain(self.generics.values().copied())
    }

    fn memory_usage(&self) -> usize {
        self.pairs.allocation_size()
            + std::mem::size_of_val(&*self.recent.slots)
            + self.wide_pairs.capacity()
                * (std::mem::size_of::<((u32, u32, i32), RelationComparisonResult)>() + 1)
                * 8
                / 7
            + self.generics.capacity()
                * (std::mem::size_of::<(Arc<str>, RelationComparisonResult)>() + 1)
                * 8
                / 7
    }
}

/// tsc-port: getRelationKey @6.0.3 (the cache key). Ordinary types key by
/// their id pair and intersection state without allocating (tsc builds the
/// string `"${source},${target}"` per lookup; the checker looks up one per
/// structured comparison); a type reference with generic arguments keeps
/// tsc's text form, which carries the shared type-parameter indices and
/// the leading `*` constraint marker `recursiveTypeRelatedTo` tests.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum RelationKey {
    Pair {
        source: u32,
        target: u32,
        intersection: i32,
    },
    Generic(Arc<str>),
}

/// The key carried by a relation walk. Each ordinary triple has exactly one
/// representation, including when its result needs the wide cache.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum CanonicalRelationKey {
    Compact(u64),
    Wide((u32, u32, i32)),
    Generic(Arc<str>),
}

const _: () = assert!(size_of::<CanonicalRelationKey>() <= size_of::<RelationKey>());

#[inline]
fn unpack_pair(key: u64) -> (u32, u32, i32) {
    const MASK: u64 = (1 << 28) - 1;
    (
        (key & MASK) as u32,
        ((key >> 28) & MASK) as u32,
        (key >> 56) as i32,
    )
}

impl From<CanonicalRelationKey> for RelationKey {
    fn from(key: CanonicalRelationKey) -> Self {
        let (source, target, intersection) = match key {
            CanonicalRelationKey::Compact(key) => unpack_pair(key),
            CanonicalRelationKey::Wide(pair) => pair,
            CanonicalRelationKey::Generic(text) => return Self::Generic(text),
        };
        Self::Pair {
            source,
            target,
            intersection,
        }
    }
}

impl CanonicalRelationKey {
    #[inline]
    pub(crate) fn pair(source: u32, target: u32, intersection: i32) -> Self {
        if let Some(key) = packed_pair(source, target, intersection) {
            debug_assert_eq!(unpack_pair(key), (source, target, intersection));
            Self::Compact(key)
        } else {
            Self::Wide((source, target, intersection))
        }
    }

    /// tsc `id.startsWith("*")`: a generic key whose reference has a
    /// constrained type parameter among its arguments.
    pub(crate) fn has_constraint_marker(&self) -> bool {
        matches!(self, Self::Generic(text) if text.starts_with('*'))
    }
}

/// tsc's string spelling of the key (`"a,b"`, `"a,b:2"`, or the generic
/// text), for tests and traces.
impl std::fmt::Display for RelationKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pair {
                source,
                target,
                intersection,
            } => {
                write!(formatter, "{source},{target}")?;
                if *intersection != 0 {
                    write!(formatter, ":{intersection}")?;
                }
                Ok(())
            }
            Self::Generic(text) => formatter.write_str(text),
        }
    }
}

/// The fields and punctuation of a generic key. Decimal spelling is needed
/// only when this sequence first enters the checker's string interner.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum GenericKeyPart {
    Number(u32),
    Punctuation(char),
    Intersection(i32),
}

impl GenericKeyPart {
    /// Append the shortest decimal spelling, filling the buffer backwards by
    /// pairs. Only the most significant pair can have a redundant zero.
    fn push_decimal(text: &mut String, mut value: u32) {
        const PAIRS: &[u8; 200] = b"00010203040506070809\
            10111213141516171819\
            20212223242526272829\
            30313233343536373839\
            40414243444546474849\
            50515253545556575859\
            60616263646566676869\
            70717273747576777879\
            80818283848586878889\
            90919293949596979899";
        let mut digits = [0; 10];
        let mut start = digits.len();
        loop {
            let pair = (value % 100) as usize * 2;
            start -= 2;
            digits[start..start + 2].copy_from_slice(&PAIRS[pair..pair + 2]);
            if value < 100 {
                start += usize::from(value < 10);
                break;
            }
            value /= 100;
        }
        text.push_str(std::str::from_utf8(&digits[start..]).expect("decimal digits are ASCII"));
    }

    fn spelling(parts: &[Self]) -> String {
        let mut text = String::new();
        for part in parts {
            match *part {
                Self::Number(id) => Self::push_decimal(&mut text, id),
                Self::Punctuation(ch) => text.push(ch),
                Self::Intersection(state) => {
                    text.push(':');
                    if state < 0 {
                        text.push('-');
                    }
                    Self::push_decimal(&mut text, state.unsigned_abs());
                }
            }
        }
        text
    }
}

/// The per-checker relation state: `[RelCache; 5]` plus the auxiliary
/// enumRelation map (symbol-id-pair keyed, 64683).
#[derive(Debug, Default)]
pub struct RelationCaches {
    per_relation: [RelationCache; 5],
    generic_keys: HashMap<Box<[GenericKeyPart]>, Arc<str>>,
    key_buffers: Vec<(Vec<GenericKeyPart>, Vec<TypeId>)>,
    pub enum_relation: HashMap<String, RelationComparisonResult>,
}

/// Rust-owned result of tsc's enum-relation `errorReporter` callback.
///
/// The verdict cache stores only success/failure. A reporting relation that
/// observes a cached failure deliberately recomputes the comparison and
/// carries one of these typed reasons back to the relation error stack.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EnumRelationError {
    MissingMember {
        source_member: SymbolId,
        target_enum: SymbolId,
    },
    MismatchedMemberValue {
        target_enum: SymbolId,
        target_member: SymbolId,
        expected: EvalValue,
        given: EvalValue,
    },
    StringVsUnknownNumeric {
        target_enum: SymbolId,
        target_member: SymbolId,
        known_string: tsc_types::JsString,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EnumRelationOutcome {
    Related,
    Unrelated(Option<EnumRelationError>),
}

impl EnumRelationOutcome {
    /// tsrs-native: closed-enum verdict projection for the typed replacement
    /// of tsc's boolean-plus-errorReporter result.
    pub(crate) const fn is_related(&self) -> bool {
        matches!(self, Self::Related)
    }
}

impl RelationCaches {
    /// Pair caches are queried by key. `values()` is only a test/counting
    /// adapter; no diagnostic, type identity or traversal uses bucket order.
    /// Give the commonly used assignability cache most of the bounded hint.
    pub(crate) fn with_capacity_hint(symbols: usize) -> Self {
        Self {
            per_relation: std::array::from_fn(|index| RelationCache {
                recent: RecentPairs::default(),
                pairs: hashbrown::HashTable::with_capacity(
                    if index == RelationKind::Assignable.cache_index() {
                        (symbols / 4).min(1 << 16)
                    } else {
                        (symbols / 32).min(1 << 12)
                    },
                ),
                wide_pairs: HashMap::default(),
                generics: HashMap::default(),
            }),
            enum_relation: HashMap::default(),
            generic_keys: HashMap::default(),
            key_buffers: Vec::new(),
        }
    }

    /// Entries and bytes of the five relation caches and the enum-relation
    /// cache (memory accounting).
    pub(crate) fn memory_usage(&self) -> (usize, usize) {
        let mut entries = self.enum_relation.len();
        let mut bytes = self.enum_relation.capacity()
            * (std::mem::size_of::<(String, RelationComparisonResult)>() + 1)
            * 8
            / 7
            + self
                .enum_relation
                .keys()
                .map(String::capacity)
                .sum::<usize>();
        bytes += self.generic_keys.capacity()
            * (std::mem::size_of::<(Box<[GenericKeyPart]>, Arc<str>)>() + 1)
            * 8
            / 7
            + self
                .generic_keys
                .iter()
                .map(|(parts, key)| {
                    std::mem::size_of_val(parts.as_ref())
                        + key.len()
                        + 2 * std::mem::size_of::<usize>()
                })
                .sum::<usize>()
            + self.key_buffers.capacity()
                * std::mem::size_of::<(Vec<GenericKeyPart>, Vec<TypeId>)>()
            + self
                .key_buffers
                .iter()
                .map(|(text, parameters)| {
                    text.capacity() * std::mem::size_of::<GenericKeyPart>()
                        + parameters.capacity() * std::mem::size_of::<TypeId>()
                })
                .sum::<usize>();
        for cache in &self.per_relation {
            entries += cache.len();
            bytes += cache.memory_usage();
        }
        (entries, bytes)
    }

    /// Return integer-keyed buffers once the owning one-shot shard has
    /// published its result. String-keyed tables are kept in the state.
    pub(crate) fn release_scalar_lookup_buffers(&mut self) {
        const {
            assert!(!std::mem::needs_drop::<u64>());
            assert!(!std::mem::needs_drop::<(
                (u32, u32, i32),
                RelationComparisonResult,
            )>());
        }
        for cache in &mut self.per_relation {
            drop(std::mem::take(&mut cache.pairs));
            drop(std::mem::take(&mut cache.wide_pairs));
        }
    }

    /// tsrs-native: Rust fixed-array accessor for tsc's separate
    /// relation cache objects.
    pub fn cache(&self, relation: RelationKind) -> &RelationCache {
        &self.per_relation[relation.cache_index()]
    }

    /// tsrs-native: mutable Rust fixed-array accessor for tsc's
    /// separate relation cache objects.
    pub fn cache_mut(&mut self, relation: RelationKind) -> &mut RelationCache {
        &mut self.per_relation[relation.cache_index()]
    }
}

impl<'a> CheckerState<'a> {
    /// tsc-port: isUnconstrainedTypeParameter @6.0.3
    /// tsc-hash: bad6eb4e0a2eee658a8d5b50043703843f725626829e75c2c1380bf0d392f281
    /// tsc-span: _tsc.js:67385-67387
    ///
    /// getConstraintOfTypeParameter FORCES constraint resolution
    /// (declared parameters keep theirs in the lazy links slot; the
    /// inline TypeData field belongs to tables-synthesized tuple
    /// parameters only), so the whole relation-key computation is
    /// fallible and `&mut`. A non-forcing links read would make the
    /// key depend on resolution order.
    fn is_unconstrained_type_parameter(&mut self, ty: TypeId) -> CheckResult<bool> {
        Ok(self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::TYPE_PARAMETER)
            && self.get_constraint_of_type_parameter(ty)?.is_none())
    }

    /// tsc-port: isNonDeferredTypeReference @6.0.3
    /// tsc-hash: cb8bb666c09074ed8ab2209f7e57402afb6f429e949578ab03331acfede9277a
    /// tsc-span: _tsc.js:67388-67390
    ///
    /// `!type.node` — a deferred reference stays "deferred" here even
    /// after its arguments resolve (the node marker never clears), so
    /// the resolved-arguments read below it never sees a vacant slot.
    fn is_non_deferred_type_reference(&self, ty: TypeId) -> bool {
        self.tables
            .object_flags_of(ty)
            .intersects(ObjectFlags::REFERENCE)
            && self.type_deferred_node(ty).is_none()
    }

    /// tsc-port: isTypeReferenceWithGenericArguments @6.0.3
    /// tsc-hash: b4b42e8e4438b8e4fc50feded93c2cd44214d3d16431695fe434401f546b4bed
    /// tsc-span: _tsc.js:67391-67393
    fn is_type_reference_with_generic_arguments(&self, ty: TypeId) -> bool {
        self.is_non_deferred_type_reference(ty) && self.has_generic_type_argument(ty)
    }

    fn has_generic_type_argument(&self, ty: TypeId) -> bool {
        self.tables.type_arguments(ty).iter().any(|&t| {
            #[cfg(test)]
            tests::GENERIC_ARGUMENT_VISITS.set(tests::GENERIC_ARGUMENT_VISITS.get() + 1);
            self.tables
                .flags_of(t)
                .intersects(TypeFlags::TYPE_PARAMETER)
                || self.is_type_reference_with_generic_arguments(t)
        })
    }

    /// tsc-port: getGenericTypeReferenceRelationKey @6.0.3
    /// tsc-hash: 004ad018a3c49d240c00501664ce847fc50356bd6acf296d2211bbd28ae9c683
    /// tsc-span: _tsc.js:67394-67422
    ///
    /// The `*` constraint-broadened marker and `=N` type-parameter
    /// backrefs; type-parameter indices are shared across BOTH sides.
    fn get_generic_type_reference_relation_key(
        &mut self,
        source: TypeId,
        target: TypeId,
        intersection_state: IntersectionState,
        ignore_constraints: bool,
    ) -> CheckResult<CanonicalRelationKey> {
        let (mut result, mut type_parameters) =
            self.relations.key_buffers.pop().unwrap_or_default();
        let key = self.write_generic_type_reference_relation_key(
            source,
            target,
            intersection_state,
            ignore_constraints,
            &mut type_parameters,
            &mut result,
        );
        let key = key.map(|()| {
            if let Some(key) = self.relations.generic_keys.get(result.as_slice()) {
                debug_assert_eq!(GenericKeyPart::spelling(&result), key.as_ref());
                CanonicalRelationKey::Generic(key.clone())
            } else {
                let key: Arc<str> = Arc::from(GenericKeyPart::spelling(&result));
                self.relations
                    .generic_keys
                    .insert(result.clone().into_boxed_slice(), key.clone());
                CanonicalRelationKey::Generic(key)
            }
        });
        result.clear();
        type_parameters.clear();
        self.relations.key_buffers.push((result, type_parameters));
        key
    }

    #[allow(clippy::too_many_arguments)]
    fn write_generic_type_reference_relation_key(
        &mut self,
        source: TypeId,
        target: TypeId,
        intersection_state: IntersectionState,
        ignore_constraints: bool,
        type_parameters: &mut Vec<TypeId>,
        result: &mut Vec<GenericKeyPart>,
    ) -> CheckResult<()> {
        let mut constraint_marker = false;
        self.get_type_reference_id(
            source,
            0,
            ignore_constraints,
            type_parameters,
            &mut constraint_marker,
            result,
        )?;
        result.push(GenericKeyPart::Punctuation(','));
        self.get_type_reference_id(
            target,
            0,
            ignore_constraints,
            type_parameters,
            &mut constraint_marker,
            result,
        )?;
        if constraint_marker {
            result.insert(0, GenericKeyPart::Punctuation('*'));
        }
        let intersection = intersection_state.bits();
        if intersection != 0 {
            result.push(GenericKeyPart::Intersection(intersection));
        }
        Ok(())
    }

    fn get_type_reference_id(
        &mut self,
        ty: TypeId,
        depth: u32,
        ignore_constraints: bool,
        type_parameters: &mut Vec<TypeId>,
        constraint_marker: &mut bool,
        result: &mut Vec<GenericKeyPart>,
    ) -> CheckResult<()> {
        result.push(GenericKeyPart::Number(
            self.tables.reference_target(ty).index(),
        ));
        let arguments = self
            .tables
            .try_type_argument_list(ty)
            .expect("generic relation keys only read resolved, non-deferred references");
        let mut arguments = self.tables.cursor(arguments);
        while let Some(t) = arguments.next(&self.tables) {
            if self
                .tables
                .flags_of(t)
                .intersects(TypeFlags::TYPE_PARAMETER)
            {
                if ignore_constraints || self.is_unconstrained_type_parameter(t)? {
                    let index = match type_parameters.iter().position(|&p| p == t) {
                        Some(index) => index,
                        None => {
                            type_parameters.push(t);
                            type_parameters.len() - 1
                        }
                    };
                    result.push(GenericKeyPart::Punctuation('='));
                    result.push(GenericKeyPart::Number(
                        u32::try_from(index).expect("type parameter ids fit u32"),
                    ));
                    continue;
                }
                *constraint_marker = true;
            } else if depth < 4 && self.is_type_reference_with_generic_arguments(t) {
                result.push(GenericKeyPart::Punctuation('<'));
                self.get_type_reference_id(
                    t,
                    depth + 1,
                    ignore_constraints,
                    type_parameters,
                    constraint_marker,
                    result,
                )?;
                result.push(GenericKeyPart::Punctuation('>'));
                continue;
            }
            result.push(GenericKeyPart::Punctuation('-'));
            result.push(GenericKeyPart::Number(t.index()));
        }
        Ok(())
    }

    /// tsc-port: getRelationKey @6.0.3
    /// tsc-hash: 9b426176f192d0d2d541f7b134eedb85ed04d05e388e762b401df39201e6f9e0
    /// tsc-span: _tsc.js:67423-67431
    ///
    /// Ids swap so the smaller comes first for the IDENTITY relation
    /// only; `:intersectionState` suffix when nonzero; NO alias
    /// context.
    #[inline]
    pub fn get_relation_key(
        &mut self,
        source: TypeId,
        target: TypeId,
        intersection_state: IntersectionState,
        relation: RelationKind,
        ignore_constraints: bool,
    ) -> CheckResult<RelationKey> {
        Ok(self
            .canonical_relation_key(
                source,
                target,
                intersection_state,
                relation,
                ignore_constraints,
            )?
            .into())
    }

    /// Build the key shared by the active comparison and its cache lookup.
    #[inline]
    pub(crate) fn canonical_relation_key(
        &mut self,
        source: TypeId,
        target: TypeId,
        intersection_state: IntersectionState,
        relation: RelationKind,
        ignore_constraints: bool,
    ) -> CheckResult<CanonicalRelationKey> {
        let (source, target) =
            if relation == RelationKind::Identity && source.index() > target.index() {
                (target, source)
            } else {
                (source, target)
            };
        if !self.is_non_deferred_type_reference(source)
            || !self.is_non_deferred_type_reference(target)
        {
            return Ok(CanonicalRelationKey::pair(
                source.index(),
                target.index(),
                intersection_state.bits(),
            ));
        }
        self.relation_key_for_eager_references(
            source,
            target,
            intersection_state,
            ignore_constraints,
        )
    }

    #[inline(never)]
    fn relation_key_for_eager_references(
        &mut self,
        source: TypeId,
        target: TypeId,
        intersection_state: IntersectionState,
        ignore_constraints: bool,
    ) -> CheckResult<CanonicalRelationKey> {
        if self.has_generic_type_argument(source) && self.has_generic_type_argument(target) {
            return self.get_generic_type_reference_relation_key(
                source,
                target,
                intersection_state,
                ignore_constraints,
            );
        }
        Ok(CanonicalRelationKey::pair(
            source.index(),
            target.index(),
            intersection_state.bits(),
        ))
    }

    /// tsc-port: isEnumTypeRelatedTo @6.0.3
    /// tsc-hash: 253c223b70908f75bb9e3be5803ad582f0412432e034ab00e01cae4a891a9dce
    /// tsc-span: _tsc.js:64673-64732
    ///
    /// Boolean callers use the cached verdict directly. Reporting callers
    /// request a typed error and therefore replay cached failures, matching
    /// tsc's `entry & Failed && errorReporter` guard without retaining a
    /// callback borrow across checker operations.
    pub fn is_enum_type_related_to(
        &mut self,
        source: SymbolId,
        target: SymbolId,
    ) -> CheckResult<bool> {
        Ok(self
            .enum_type_relation(source, target, /*collect_error*/ false)?
            .is_related())
    }

    /// tsrs-native: typed outcome/cache worker behind the pinned
    /// `isEnumTypeRelatedTo` port, replacing its callback borrow with an
    /// owned `EnumRelationError` while retaining cached-verdict replay.
    pub(crate) fn enum_type_relation(
        &mut self,
        source: SymbolId,
        target: SymbolId,
        collect_error: bool,
    ) -> CheckResult<EnumRelationOutcome> {
        let source_symbol = if self
            .binder
            .symbol(source)
            .flags
            .intersects(SymbolFlags::ENUM_MEMBER)
        {
            self.get_parent_of_symbol(source)
                .expect("enum member symbols have enum parents")
        } else {
            source
        };
        let target_symbol = if self
            .binder
            .symbol(target)
            .flags
            .intersects(SymbolFlags::ENUM_MEMBER)
        {
            self.get_parent_of_symbol(target)
                .expect("enum member symbols have enum parents")
        } else {
            target
        };
        if source_symbol == target_symbol {
            return Ok(EnumRelationOutcome::Related);
        }
        {
            let source_data = self.binder.symbol(source_symbol);
            let target_data = self.binder.symbol(target_symbol);
            if source_data.escaped_name != target_data.escaped_name
                || !source_data.flags.intersects(SymbolFlags::REGULAR_ENUM)
                || !target_data.flags.intersects(SymbolFlags::REGULAR_ENUM)
            {
                return Ok(EnumRelationOutcome::Unrelated(None));
            }
        }
        let id = format!("{},{}", source_symbol.index(), target_symbol.index());
        if let Some(&entry) = self.relations.enum_relation.get(&id) {
            if !(collect_error && entry.intersects(RelationComparisonResult::FAILED)) {
                return Ok(if entry.intersects(RelationComparisonResult::SUCCEEDED) {
                    EnumRelationOutcome::Related
                } else {
                    EnumRelationOutcome::Unrelated(None)
                });
            }
        }
        let target_enum_type = self.get_type_of_symbol(target_symbol)?;
        let source_enum_type = self.get_type_of_symbol(source_symbol)?;
        let source_properties = self.get_properties_of_type_full(source_enum_type)?;
        for source_property in source_properties {
            if !self
                .binder
                .symbol(source_property)
                .flags
                .intersects(SymbolFlags::ENUM_MEMBER)
            {
                continue;
            }
            let name = self.binder.symbol(source_property).escaped_name;
            let target_property = self
                .get_property_of_type_full(target_enum_type, name)?
                .filter(|&property| {
                    self.binder
                        .symbol(property)
                        .flags
                        .intersects(SymbolFlags::ENUM_MEMBER)
                });
            let Some(target_property) = target_property else {
                self.relations
                    .enum_relation
                    .insert(id, RelationComparisonResult::FAILED);
                return Ok(EnumRelationOutcome::Unrelated(collect_error.then_some(
                    EnumRelationError::MissingMember {
                        source_member: source_property,
                        target_enum: target_symbol,
                    },
                )));
            };
            let source_declaration = self
                .get_declaration_of_kind(source_property, SyntaxKind::EnumMember)
                .expect("binder invariant: ENUM_MEMBER symbols carry their EnumMember declaration");
            let target_declaration = self
                .get_declaration_of_kind(target_property, SyntaxKind::EnumMember)
                .expect("binder invariant: ENUM_MEMBER symbols carry their EnumMember declaration");
            let source_value = self.get_enum_member_value(source_declaration)?.value;
            let target_value = self.get_enum_member_value(target_declaration)?.value;
            if source_value != target_value {
                let source_is_string = matches!(source_value, Some(EvalValue::Str(_)));
                let target_is_string = matches!(target_value, Some(EvalValue::Str(_)));
                if (source_value.is_some() && target_value.is_some())
                    || source_is_string
                    || target_is_string
                {
                    let error = if collect_error {
                        match (target_value.clone(), source_value.clone()) {
                            (Some(expected), Some(given)) => {
                                Some(EnumRelationError::MismatchedMemberValue {
                                    target_enum: target_symbol,
                                    target_member: target_property,
                                    expected,
                                    given,
                                })
                            }
                            (expected, given) => {
                                let known_string = expected
                                    .or(given)
                                    .and_then(|value| match value {
                                        EvalValue::Str(value) => Some(value),
                                        EvalValue::Num(_) => None,
                                    })
                                    .expect("string/unknown enum mismatch has a known string");
                                Some(EnumRelationError::StringVsUnknownNumeric {
                                    target_enum: target_symbol,
                                    target_member: target_property,
                                    known_string,
                                })
                            }
                        }
                    } else {
                        None
                    };
                    self.relations
                        .enum_relation
                        .insert(id, RelationComparisonResult::FAILED);
                    return Ok(EnumRelationOutcome::Unrelated(error));
                }
            }
        }
        self.relations
            .enum_relation
            .insert(id, RelationComparisonResult::SUCCEEDED);
        Ok(EnumRelationOutcome::Related)
    }
}

#[cfg(test)]
#[path = "../tests/unit/relate/tests.rs"]
mod tests;
