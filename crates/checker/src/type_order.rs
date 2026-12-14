//! The checker half of stable type ordering (tsc 6.0.3
//! `--stableTypeOrdering`, _tsc.js:46478-46479 and 90575-90609): the parts
//! of `compareTypes` that read symbols, nodes and type mappers, plus the
//! symbol sorts the option adds (`getNamedMembers` 50145-50189 and
//! `sortSymbolsIfTSGoCompat` 90575-90580).
//!
//! tsrs-native: [`OrderCtx`] borrows the binder, the links and the mapper
//! arena as separate fields of the checker state, so a table method can take
//! the order while the state's type tables are borrowed mutably.

use std::cmp::Ordering;

use tsc_syntax::{NodeData, NodeId};
use tsc_types::tables::TypeTables;
use tsc_types::type_order::{compare_type_lists, compare_types};
use tsc_types::{MapperId, SymbolFlags, SymbolId, TypeId, TypeOrder, TypeOrderContext};

use crate::instantiate::{MapperStore, TypeMapper};
use crate::links::LinksTables;
use crate::program::ProgramBinder;
use crate::state::{CheckerState, SymbolIds};

/// The order context of one checker state. [`OrderCtx::order`] is `None`
/// with the option off (tsc's type-id order), so the table methods keep
/// their default path.
pub(crate) struct OrderCtx<'s, 'a> {
    binder: &'s ProgramBinder<'a>,
    links: &'s LinksTables,
    mappers: &'s MapperStore,
    stable: bool,
}

/// Build the [`OrderCtx`] of a checker state from its fields, leaving the
/// state's `tables` free for a mutable borrow in the same expression.
macro_rules! order_ctx {
    ($state:expr) => {
        $crate::type_order::OrderCtx::new(
            &$state.binder,
            &$state.links,
            &$state.mappers,
            $state.stable_type_ordering,
        )
    };
}
pub(crate) use order_ctx;

impl<'s, 'a> OrderCtx<'s, 'a> {
    pub(crate) fn new(
        binder: &'s ProgramBinder<'a>,
        links: &'s LinksTables,
        mappers: &'s MapperStore,
        stable: bool,
    ) -> Self {
        Self {
            binder,
            links,
            mappers,
            stable,
        }
    }

    /// The order to pass to the type tables.
    pub(crate) fn order(&self) -> TypeOrder<'_> {
        if self.stable {
            Some(self)
        } else {
            None
        }
    }

    fn node_position(&self, node: NodeId) -> (usize, u32) {
        (
            self.binder.file_index_of_node(node),
            self.binder.node_record(node).pos,
        )
    }

    /// The `name.escapedText` of a labeled tuple element declaration
    /// (a named tuple member or a parameter); `None` for a binding pattern.
    fn element_label_name(&self, node: NodeId) -> Option<tsc_types::EscapedName> {
        let name = match self.binder.node_record(node).data() {
            NodeData::NamedTupleMember(data) => data.name,
            NodeData::Parameter(data) => data.name,
            _ => None,
        }?;
        match self.binder.node_record(name).data() {
            NodeData::Identifier(data) => Some(data.escaped_text),
            _ => None,
        }
    }

    fn mapper_kind(mapper: &TypeMapper) -> u8 {
        // tsgo TypeMapperKind (checker/mapper.go:13-18): Unknown, Simple,
        // Array, Merged. Every other mapper is Unknown, including the one
        // that maps its sources to a single target
        // (ArrayToSingleTypeMapper), which is an array mapper without
        // targets here. tsc 6.0.3 ordered its own six kinds instead.
        match mapper {
            TypeMapper::Simple { .. } => 1,
            TypeMapper::Array {
                targets: Some(_), ..
            } => 2,
            TypeMapper::Merged { .. } => 3,
            TypeMapper::Array { targets: None, .. }
            | TypeMapper::Deferred(_)
            | TypeMapper::Function(_)
            | TypeMapper::Composite { .. } => 0,
        }
    }

    /// The position part of a symbol's `compareSymbols` key: declared
    /// symbols first, by the Program file index and position of their first
    /// declaration (`compareNodes`); undeclared symbols after them.
    #[inline(always)]
    fn symbol_key(
        &self,
        symbol: SymbolId,
        container: Option<&mut DeclarationRanges<'_>>,
    ) -> SymbolKey {
        let record = self.binder.symbol(symbol);
        let first = record.first_declaration();
        let (mut file_rank, pos, end) = match first {
            Some(declaration) => {
                let file = self.binder.file_index_of_node(declaration);
                debug_assert!(file < SymbolKey::UNDECLARED);
                let node = self.binder.node_record(declaration);
                (file, node.pos, node.end)
            }
            None => (SymbolKey::UNDECLARED, 0, 0),
        };
        // Containment uses the value declaration. Usually that was the
        // first declaration and its range is already in hand.
        if let Some(ranges) = container {
            let inside = record.value_declaration.is_some_and(|value| {
                if Some(value) == first {
                    ranges.contains(pos, end)
                } else {
                    let node = self.binder.node_record(value);
                    ranges.contains(node.pos, node.end)
                }
            });
            if !inside {
                file_rank |= SymbolKey::OUTSIDE;
            }
        }
        SymbolKey {
            file_rank,
            pos,
            symbol,
        }
    }

    /// `compareSymbols` on two precomputed keys: the declaration position,
    /// then the name (UTF-16 code units) and creation order on ties, as
    /// [`TypeOrderContext::compare_symbols`] decides them.
    #[inline]
    fn compare_keys(&self, a: &SymbolKey, b: &SymbolKey) -> Ordering {
        a.file_rank
            .cmp(&b.file_rank)
            .then_with(|| a.pos.cmp(&b.pos))
            .then_with(|| self.compare_tied_symbols(a.symbol, b.symbol))
    }

    // During a sort one symbol always has one position key, so even
    // identity needs testing only on a tie. Keep the name and creation
    // order comparisons out of the common position comparison.
    #[inline(never)]
    fn compare_tied_symbols(&self, a: SymbolId, b: SymbolId) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        self.compare_symbol_names(a, b)
            .then_with(|| self.binder.compare_symbol_creation_order(a, b))
    }

    /// Sort `symbols` by `compareSymbols`. The declaration position of each
    /// symbol is looked up once, not once per comparison: the member lists
    /// of every resolved object type pass through here, so the lookups
    /// (which route through the owning file's node slice) dominated the
    /// cost of stable ordering.
    pub(crate) fn sort_symbols(&self, symbols: &mut [SymbolId]) {
        if symbols.len() < 2 {
            return;
        }
        let mut keys: Vec<SymbolKey> = symbols
            .iter()
            .map(|&symbol| self.symbol_key(symbol, None))
            .collect();
        keys.sort_by(|a, b| self.compare_keys(a, b));
        for (slot, key) in symbols.iter_mut().zip(&keys) {
            *slot = key.symbol;
        }
    }
}

/// A symbol's precomputed `compareSymbols` position (see
/// [`OrderCtx::symbol_key`]).
#[derive(Clone, Copy)]
struct SymbolKey {
    file_rank: usize,
    pos: u32,
    symbol: SymbolId,
}

impl SymbolKey {
    // The file index addresses a non-zero-sized entry in a Vec, whose
    // allocation cannot exceed isize::MAX bytes. The last rank in each
    // group can therefore represent an undeclared symbol. Folding the
    // outside group into the rank keeps the sort keys at two words on
    // 64-bit targets, even for a class or interface with inherited members.
    const UNDECLARED: usize = isize::MAX as usize;
    const OUTSIDE: usize = Self::UNDECLARED + 1;
}

impl TypeOrderContext for OrderCtx<'_, '_> {
    /// tsc-port: compareSymbols @6.0.3
    /// tsc-span: _tsc.js:90581-90596
    fn compare_symbols(&self, s1: Option<SymbolId>, s2: Option<SymbolId>) -> Ordering {
        if s1 == s2 {
            return Ordering::Equal;
        }
        let (Some(s1), Some(s2)) = (s1, s2) else {
            return if s1.is_none() {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        };
        let symbol1 = self.binder.symbol(s1);
        let symbol2 = self.binder.symbol(s2);
        let declarations1: &[NodeId] = symbol1.declarations();
        let declarations2: &[NodeId] = symbol2.declarations();
        if !declarations1.is_empty() && !declarations2.is_empty() {
            let c = self.compare_nodes(declarations1[0].index(), declarations2[0].index());
            if c != Ordering::Equal {
                return c;
            }
        } else if !declarations1.is_empty() {
            return Ordering::Less;
        } else if !declarations2.is_empty() {
            return Ordering::Greater;
        }
        if symbol1.escaped_name != symbol2.escaped_name {
            // tsgo `strings.Compare(s1.Name(), s2.Name())`: byte order.
            let c = symbol1.escaped_name.cmp(&symbol2.escaped_name);
            if c != Ordering::Equal {
                return c;
            }
        }
        // tsgo falls back to getSymbolId, assigned on first use. Our existing
        // creation order stays the fallback when physical source rooms are
        // issued before Program order is known; transients follow persistent
        // symbols. Two same-named declaration-less symbols are rare.
        self.binder.compare_symbol_creation_order(s1, s2)
    }

    fn compare_symbol_names(&self, s1: SymbolId, s2: SymbolId) -> Ordering {
        let name1 = self.binder.symbol(s1).escaped_name;
        let name2 = self.binder.symbol(s2).escaped_name;
        // tsgo `compareTypeNames`: `strings.Compare` of the names, byte
        // order (`EscapedName`'s `Ord`; equal ids answer without the text).
        name1.cmp(&name2)
    }

    /// tsc-port: compareNodes @6.0.3
    /// tsc-span: _tsc.js:90597-90609
    fn compare_nodes(&self, n1: u32, n2: u32) -> Ordering {
        if n1 == n2 {
            return Ordering::Equal;
        }
        let (file1, pos1) = self.node_position(NodeId::new(n1));
        let (file2, pos2) = self.node_position(NodeId::new(n2));
        if file1 != file2 {
            // Order by index of file in the containing program
            return file1.cmp(&file2);
        }
        // In the same file, order by source position
        pos1.cmp(&pos2)
    }

    /// tsc-port: compareElementLabels @6.0.3
    /// tsc-span: _tsc.js:90837-90848
    fn compare_element_labels(&self, n1: Option<u32>, n2: Option<u32>) -> Ordering {
        if n1 == n2 {
            return Ordering::Equal;
        }
        let (Some(n1), Some(n2)) = (n1, n2) else {
            return if n1.is_none() {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        };
        let name1 = self.element_label_name(NodeId::new(n1));
        let name2 = self.element_label_name(NodeId::new(n2));
        match (name1, name2) {
            // tsgo `strings.Compare` of the label texts: byte order.
            (Some(name1), Some(name2)) => name1.cmp(&name2),
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
        }
    }

    fn deferred_mapper(&self, ty: TypeId) -> Option<MapperId> {
        *self.links.type_cold().deferred_mapper.get(ty)
    }

    fn first_declaration(&self, symbol: Option<SymbolId>) -> Option<u32> {
        let symbol = symbol?;
        self.binder
            .symbol(symbol)
            .declarations()
            .first()
            .map(|declaration| declaration.index())
    }

    fn mapped_instantiation_mapper(&self, mapper: Option<MapperId>) -> Option<MapperId> {
        let mapper = mapper?;
        match self.mappers.get(mapper) {
            TypeMapper::Composite { mapper2, .. } => Some(mapper2),
            _ => Some(mapper),
        }
    }

    /// tsc-port: compareTypeMappers @6.0.3
    /// tsc-span: _tsc.js:90859-90898
    ///
    /// The kinds are tsgo's (compareTypeMappers, checker/utilities.go:716-755).
    fn compare_mappers(
        &self,
        tables: &TypeTables,
        m1: Option<MapperId>,
        m2: Option<MapperId>,
    ) -> Ordering {
        let (m1, m2) = match (m1, m2) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Greater,
            (Some(_), None) => return Ordering::Less,
            (Some(m1), Some(m2)) => (m1, m2),
        };
        if m1 == m2 {
            return Ordering::Equal;
        }
        let mapper1 = self.mappers.get(m1);
        let mapper2 = self.mappers.get(m2);
        let c = Self::mapper_kind(&mapper1).cmp(&Self::mapper_kind(&mapper2));
        if c != Ordering::Equal {
            return c;
        }
        match (&mapper1, &mapper2) {
            (
                TypeMapper::Simple {
                    source: source1,
                    target: target1,
                },
                TypeMapper::Simple {
                    source: source2,
                    target: target2,
                },
            ) => {
                let c = compare_types(tables, self, *source1, *source2);
                if c != Ordering::Equal {
                    return c;
                }
                compare_types(tables, self, *target1, *target2)
            }
            (
                TypeMapper::Array {
                    sources: sources1,
                    targets: targets1,
                },
                TypeMapper::Array {
                    sources: sources2,
                    targets: targets2,
                },
            ) => {
                let c = compare_type_lists(
                    tables,
                    self,
                    Some(self.mappers.list(*sources1)),
                    Some(self.mappers.list(*sources2)),
                );
                if c != Ordering::Equal {
                    return c;
                }
                compare_type_lists(
                    tables,
                    self,
                    targets1.map(|list| self.mappers.list(list)),
                    targets2.map(|list| self.mappers.list(list)),
                )
            }
            (
                TypeMapper::Merged {
                    mapper1: first1,
                    mapper2: second1,
                },
                TypeMapper::Merged {
                    mapper1: first2,
                    mapper2: second2,
                },
            ) => {
                let c = self.compare_mappers(tables, Some(*first1), Some(*first2));
                if c != Ordering::Equal {
                    return c;
                }
                self.compare_mappers(tables, Some(*second1), Some(*second2))
            }
            _ => Ordering::Equal,
        }
    }
}

/// Scratch belongs to one checker. A call takes both vectors out before
/// building keys, so a nested call can only take empty, independent buffers.
#[derive(Default)]
pub(crate) struct NamedMemberOrderBuffers {
    keys: Vec<SymbolKey>,
    ranges: Vec<(u32, u32)>,
    recent: Vec<MemberPermutation>,
}

/// Two instantiations can have different symbols in the same declaration
/// order. Save the permutation only where no tie needed a name or a symbol
/// creation order. The only remaining inputs to the comparison are the
/// first declaration, and for a class or interface, containment of the
/// value declaration. File-binder containers and the nodes are immutable.
/// Member symbols may be transient, so check their inputs afresh on every
/// use and always select from the current list.
#[derive(Default)]
struct MemberPermutation {
    container: Option<SymbolId>,
    order: Vec<MemberPosition>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MemberPosition {
    input: u32,
    first: Option<NodeId>,
    value: Option<NodeId>,
}

impl MemberPosition {
    #[inline]
    fn read(binder: &ProgramBinder<'_>, members: &[SymbolId], input: u32, grouped: bool) -> Self {
        let symbol = binder.symbol(members[input as usize]);
        Self {
            input,
            first: symbol.first_declaration(),
            value: if grouped {
                symbol.value_declaration
            } else {
                None
            },
        }
    }
}

impl MemberPermutation {
    fn slot(
        binder: &ProgramBinder<'_>,
        members: &[SymbolId],
        container: Option<SymbolId>,
    ) -> Option<usize> {
        if !(9..=512).contains(&members.len()) {
            return None;
        }
        let key = match container {
            Some(id) if id.index() & tsc_types::TRANSIENT_SYMBOL_BIT != 0 => return None,
            Some(id) => id.index(),
            None => binder.symbol(members[0]).first_declaration()?.position(),
        };
        Some(
            (u64::from(key).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - 32usize.ilog2())) as usize,
        )
    }

    fn matches(
        &self,
        binder: &ProgramBinder<'_>,
        members: &[SymbolId],
        container: Option<SymbolId>,
    ) -> bool {
        self.container == container
            && self.order.len() == members.len()
            && self.order.iter().all(|&position| {
                position
                    == MemberPosition::read(binder, members, position.input, container.is_some())
            })
    }

    /// Return whether the input positions alone determine the order.
    fn sort(
        &mut self,
        ctx: &OrderCtx<'_, '_>,
        members: &[SymbolId],
        container: Option<SymbolId>,
        keys: &[SymbolKey],
    ) -> bool {
        self.container = container;
        self.order.clear();
        self.order.extend(
            (0..members.len() as u32)
                .map(|i| MemberPosition::read(ctx.binder, members, i, container.is_some())),
        );
        let key = |p: &MemberPosition| &keys[p.input as usize];
        self.order.sort_by(|a, b| ctx.compare_keys(key(a), key(b)));
        self.order.windows(2).all(|pair| {
            let (a, b) = (key(&pair[0]), key(&pair[1]));
            (a.file_rank, a.pos) != (b.file_rank, b.pos)
        })
    }
}

/// Containment compares positions across all declarations of a merged symbol.
struct DeclarationRanges<'a> {
    ranges: &'a [(u32, u32)],
    previous: Option<(u32, u32)>,
    indexed: bool,
}

impl<'a> DeclarationRanges<'a> {
    fn new(ranges: &'a mut [(u32, u32)], member_count: usize) -> Self {
        // For short lists the linear search avoids sorting scratch ranges.
        let indexed = ranges.len() >= 8 && member_count >= 32;
        if indexed {
            ranges.sort_unstable_by_key(|&(start, _)| start);
            let mut max_end = 0;
            for (_, end) in ranges.iter_mut() {
                max_end = max_end.max(*end);
                *end = max_end;
            }
        }
        Self {
            ranges,
            previous: None,
            indexed,
        }
    }

    fn contains(&mut self, pos: u32, end: u32) -> bool {
        let covers = |(start, stop): (u32, u32)| start <= pos && end <= stop;
        if let &[range] = self.ranges {
            return covers(range);
        }
        if self.previous.is_some_and(covers) {
            return true;
        }
        let found = if self.indexed {
            // Any earlier start qualifies. Its largest end is stored at the
            // last qualifying start, including when several starts coincide.
            let count = self.ranges.partition_point(|&(start, _)| start <= pos);
            self.ranges[..count]
                .last()
                .copied()
                .filter(|&range| covers(range))
        } else {
            self.ranges.iter().copied().find(|&range| covers(range))
        };
        if found.is_some() {
            self.previous = found;
        }
        found.is_some()
    }
}

impl<'a> CheckerState<'a> {
    /// tsc-port: sortSymbolsIfTSGoCompat @6.0.3
    /// tsc-span: _tsc.js:90575-90580
    pub(crate) fn sort_symbols_if_stable(&self, symbols: &mut [SymbolId]) {
        if self.stable_type_ordering {
            order_ctx!(self).sort_symbols(symbols);
        }
    }

    /// The stable-ordering member order of `getNamedMembers` (50145-50189):
    /// with a class or interface container, the members declared inside
    /// one of its declarations come first; each group is sorted by
    /// `compareSymbols`. With the option off the list is left in its
    /// insertion order, as tsc's default path returns it.
    ///
    /// One sort over keys that carry the group as their first component is
    /// the two sorted groups concatenated; the container's declaration
    /// ranges are read once rather than once per member.
    pub(crate) fn order_named_members_if_stable(
        &self,
        members: &mut [SymbolId],
        container: Option<SymbolId>,
    ) {
        if !self.stable_type_ordering || members.len() < 2 {
            return;
        }
        let mut buffers = self.named_member_order_buffers.take();
        self.collect_member_keys(
            members,
            self.member_group(container),
            &mut buffers.keys,
            &mut buffers.ranges,
        );
        let ctx = order_ctx!(self);
        buffers.keys.sort_by(|a, b| ctx.compare_keys(a, b));
        for (slot, key) in members.iter_mut().zip(&buffers.keys) {
            *slot = key.symbol;
        }
        self.named_member_order_buffers.set(buffers);
    }

    /// A filtered snapshot is already immutable. Read the sorted IDs out
    /// of the key buffer directly so that a list which needs reordering
    /// allocates only its final Arc, and a full list already in order can
    /// keep the table's allocation.
    pub(crate) fn order_named_member_list(
        &self,
        members: &crate::member_table::FrozenMembers,
        properties: SymbolIds,
        container: Option<SymbolId>,
    ) -> SymbolIds {
        if !self.stable_type_ordering || properties.len() < 2 {
            return properties;
        }
        let mut buffers = self.named_member_order_buffers.take();
        let group = self.member_group(container);
        let ctx = order_ctx!(self);
        let result = if let Some(index) = MemberPermutation::slot(&self.binder, &properties, group)
        {
            if buffers.recent.is_empty() {
                buffers.recent.resize_with(32, MemberPermutation::default);
            }
            let entry = &mut buffers.recent[index];
            let hit = entry.matches(&self.binder, &properties, group);
            let keep = if hit {
                true
            } else {
                self.collect_member_keys(
                    &properties,
                    group,
                    &mut buffers.keys,
                    &mut buffers.ranges,
                );
                entry.sort(&ctx, &properties, group, &buffers.keys)
            };
            let sorted = entry.order.iter().map(|p| properties[p.input as usize]);
            debug_assert!(
                !hit || {
                    let mut checked = properties.to_vec();
                    self.order_named_members_if_stable(&mut checked, container);
                    sorted.clone().eq(checked)
                }
            );
            let result = Self::publish_ordered_members(members, &properties, sorted);
            if !keep {
                entry.order.clear();
            }
            result
        } else {
            self.collect_member_keys(&properties, group, &mut buffers.keys, &mut buffers.ranges);
            buffers.keys.sort_by(|a, b| ctx.compare_keys(a, b));
            Self::publish_ordered_members(
                members,
                &properties,
                buffers.keys.iter().map(|key| key.symbol),
            )
        };
        self.named_member_order_buffers.set(buffers);
        result
    }

    #[inline]
    fn publish_ordered_members(
        members: &crate::member_table::FrozenMembers,
        properties: &SymbolIds,
        sorted: impl Iterator<Item = SymbolId> + Clone,
    ) -> SymbolIds {
        if properties.len() == members.len() && sorted.clone().eq(members.symbols().iter().copied())
        {
            members.symbol_list()
        } else if properties.len() != members.len() && sorted.clone().eq(properties.iter().copied())
        {
            properties.clone()
        } else {
            SymbolIds::from_nonempty_arc(sorted.collect())
        }
    }

    fn member_group(&self, container: Option<SymbolId>) -> Option<SymbolId> {
        container.filter(|&container| {
            self.binder
                .symbol(container)
                .flags
                .intersects(SymbolFlags::CLASS | SymbolFlags::INTERFACE)
        })
    }

    fn collect_member_keys(
        &self,
        members: &[SymbolId],
        class_or_interface: Option<SymbolId>,
        keys: &mut Vec<SymbolKey>,
        container_ranges: &mut Vec<(u32, u32)>,
    ) {
        let ctx = order_ctx!(self);
        // getNamedMembers' `isDeclarationContainedBy` (50178-50188): the
        // symbol's value declaration lies within one of the container's
        // declarations (positions compared as tsc does, without a file check).
        keys.clear();
        container_ranges.clear();
        if let Some(container) = class_or_interface {
            let declarations: &[NodeId] = self.binder.symbol(container).declarations();
            container_ranges.extend(
                declarations
                    .iter()
                    .map(|&declaration| (self.pos_of(declaration), self.end_of(declaration))),
            );
        }
        let mut containment = DeclarationRanges::new(container_ranges, members.len());
        let mut ranges = (!containment.ranges.is_empty()).then_some(&mut containment);
        keys.extend(
            members
                .iter()
                .map(|&symbol| ctx.symbol_key(symbol, ranges.as_deref_mut())),
        );
    }

    // ---- table twins that take this checker's order ----

    /// `tables.get_regular_type_of_literal_type` with this checker's order.
    #[inline]
    pub(crate) fn regular_type_of_literal_type(&mut self, ty: TypeId) -> TypeId {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(tsc_types::TypeFlags::FRESHABLE) {
            return self
                .tables
                .type_of(ty)
                .regular_type()
                .expect("freshable regular link");
        }
        if !flags.intersects(tsc_types::TypeFlags::UNION) {
            return ty;
        }
        self.regular_type_of_literal_type_worker(ty)
    }

    #[inline(never)]
    pub(crate) fn regular_type_of_literal_type_worker(&mut self, ty: TypeId) -> TypeId {
        let ctx = order_ctx!(self);
        self.tables
            .get_regular_type_of_literal_type(ctx.order(), ty)
    }

    /// `tables.remove_type` (tsgo removeType) with this checker's order.
    pub(crate) fn remove_type(&mut self, ty: TypeId, target: TypeId) -> TypeId {
        let ctx = order_ctx!(self);
        self.tables.remove_type(ctx.order(), ty, target)
    }

    /// As in TypeTables::add_optionality, only optional slots under
    /// strict null checks can need a union. Avoid materializing an
    /// ordering context on every required parameter read.
    #[inline]
    pub(crate) fn add_optionality(
        &mut self,
        ty: TypeId,
        is_property: bool,
        is_optional: bool,
    ) -> TypeId {
        if !is_optional || !self.tables.strict_null_checks {
            return ty;
        }
        self.optional_slot_type(ty, is_property)
    }

    #[inline(never)]
    fn optional_slot_type(&mut self, ty: TypeId, is_property: bool) -> TypeId {
        let ctx = order_ctx!(self);
        self.tables.get_optional_type(ctx.order(), ty, is_property)
    }

    /// `tables.get_tuple_target_type` with this checker's order.
    pub(crate) fn tuple_target_type(
        &mut self,
        element_flags: tsc_types::tables::TupleTargetFlags<'_>,
        readonly: bool,
        named_member_declarations: Option<&[Option<u32>]>,
    ) -> TypeId {
        let ctx = order_ctx!(self);
        self.tables.get_tuple_target_type(
            ctx.order(),
            element_flags,
            readonly,
            named_member_declarations,
        )
    }
}

#[cfg(test)]
#[path = "../tests/unit/type_order/tests.rs"]
mod tests;
