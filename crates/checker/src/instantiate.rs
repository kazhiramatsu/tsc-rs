//! Type instantiation (M4 5.2) — instantiateType + the TypeMapper
//! machinery (checker-foundations §6).
//!
//! TypeMapper is the CLOSED enum of tsc's six TypeMapKind shapes
//! (flags.rs TypeMapKind) — never a HashMap. Mappers are arena-
//! allocated on CheckerState so MapperId equality IS tsc's mapper
//! object identity (findActiveMapper 73616 compares `===`); every
//! make* call allocates a fresh id exactly like tsc object creation.
//!
//! StringMapping goes live here too: getStringMappingType + the
//! generic-operand interning (tables) — `Uppercase<T>` reaches it via
//! getTypeAliasInstantiation (5.2 follow-up); relation arms flipped in
//! structural.rs/unions.rs pin at 5.3b.

use tsc_binder::SymbolId;
use tsc_diagnostics::gen as diagnostics;
use tsc_syntax::{for_each_child, NodeData, NodeId, NodeLookup, Published, SyntaxKind};
use tsc_types::{
    CheckFlags, ElementFlags, InferenceFlags, InferencePriority, IntersectionFlags,
    MappedTypeModifiers, ObjectFlags, SignatureFlags, SymbolFlags, TypeData, TypeFlags, TypeId,
    TypeSystemPropertyName, UnionReduction,
};

use crate::state::{CheckResult, CheckerState, ResolutionTarget, SignatureId};
use tsc_binder::NameKey;
use tsc_types::perf::{self, PerfCounter};

pub use tsc_types::MapperId;

/// tsc-port: makeDeferredTypeMapper @6.0.3
/// tsc-hash: 11cf19c83b088bf7ae4ff74f09b4c0c2aae1d17efdd20ebee18049a409183c7c
/// tsc-span: _tsc.js:63368-63370
///
/// Deferred mapper thunks — a closed enum instead of stored closures.
/// The M6 7.1 pair closes over an inference context: sources are the
/// context's per-slot type parameters (looked up dynamically — see
/// the InferenceContext doc for the creation-stability proof that
/// this equals tsc's creation-time snapshot), targets are the
/// fixing/non-fixing thunk bodies (inference.rs *_mapper_target).
#[derive(Clone, Copy, Debug)]
pub enum DeferredMapperTargets {
    /// makeFixingMapperForContext (68258).
    InferenceFixing(crate::inference::InferenceContextId),
    /// makeNonFixingMapperForContext (68271).
    InferenceNonFixing(crate::inference::InferenceContextId),
    /// getInferredTypeParameterConstraint's makeDeferredTypeMapper
    /// (60072-60076): each target thunk resolves one effective type
    /// argument only if its source is actually mapped.
    EffectiveTypeArguments {
        node: NodeId,
        type_parameters: MapperList,
    },
}

/// A list of types a mapper holds: a list in the checker's arena
/// (`TypeTables::arena`), its length in its header.
///
/// tsrs-native: a checker creates millions of mappers, so their source and
/// target lists live in the arena beside the mapper records instead of one
/// heap allocation each (tsc closes over the arrays).
#[derive(Clone, Copy, Debug)]
pub struct MapperList(tsc_arena::Ref<tsc_arena::List<TypeId>>);

impl MapperList {
    /// TypeTables interns exactly this list representation in the same
    /// checker arena. Its extra header word is a hash. Mappers only read
    /// the immutable items, which live as long as the mapper records.
    #[inline]
    fn interned(id: tsc_types::TypeListId) -> Self {
        Self(stored(tsc_arena::Ref::from_raw(id.position())))
    }

    /// The list's types. The checker's arena outlives every use.
    #[inline(always)]
    fn types(self) -> &'static [TypeId] {
        self.0.items()
    }
}

tsc_arena::record! {
    /// A stored mapper in the checker's arena: a word with its kind (low
    /// byte), a function mapper's form (second byte) and its inference
    /// lifetime flags (third byte; see `inference_storage`), then its
    /// operands (see [`MapperStore::get`]).
    struct MapperRecord {
        word: tsc_arena::ArenaCell<u32>,
        a: u32,
        b: u32,
        spare: u32,
    }
}

// A stored mapper is sixteen bytes, as the vector's enum was.
const _: () = assert!(std::mem::size_of::<MapperRecord>() == 16);

const MAPPER_SIMPLE: u32 = 0;
const MAPPER_ARRAY: u32 = 1;
const MAPPER_INFERENCE_FIXING: u32 = 2;
const MAPPER_INFERENCE_NON_FIXING: u32 = 3;
const MAPPER_EFFECTIVE_TYPE_ARGUMENTS: u32 = 4;
const MAPPER_FUNCTION: u32 = 5;
const MAPPER_COMPOSITE: u32 = 6;
const MAPPER_MERGED: u32 = 7;
const MAPPER_LIFETIME_SHIFT: u32 = 16;

/// A stored identity's word: its position, never zero.
#[inline(always)]
fn stored<T>(position: Option<T>) -> T {
    position.expect("a stored identity is nonzero")
}

/// The checker's mappers: records in the checker's arena, a mapper's
/// identity its record's handle, given in creation order; mappers are never
/// removed and never change but for their inference lifetime flags. The
/// store itself keeps the counts the memory report prints.
#[derive(Default)]
pub(crate) struct MapperStore {
    count: usize,
    list_bytes: usize,
    // Only the immutable input lists are shared. The records themselves
    // have distinct identities and independent inference lifetime flags.
    // A collision forgets a handle. The arena still owns every list.
    reference_sources: [Option<(tsc_types::TypeListId, TypeId, MapperList)>; 32],
    conditional_sources: [Option<(tsc_types::ConditionalRootId, MapperList)>; 32],
}

impl MapperStore {
    #[inline(always)]
    fn record(id: MapperId) -> &'static MapperRecord {
        stored(tsc_arena::Ref::<MapperRecord>::from_raw(id.position())).get()
    }

    /// Inspect only the low byte. Materializing all mapper variants just
    /// to test this would duplicate the decode in the mapping operation.
    #[inline]
    fn is_direct(id: MapperId) -> bool {
        matches!(
            Self::record(id).word.get() & 0xff,
            MAPPER_SIMPLE | MAPPER_ARRAY
        )
    }

    /// The mapper `id`.
    #[inline(always)]
    pub(crate) fn get(&self, id: MapperId) -> TypeMapper {
        use crate::inference_storage::InferenceHandle;
        let record = Self::record(id);
        let word = record.word.get();
        let (a, b) = (record.a, record.b);
        let list = |raw: u32| tsc_arena::Ref::from_raw(raw).map(MapperList);
        match word & 0xff {
            MAPPER_SIMPLE => TypeMapper::Simple {
                source: stored(TypeId::from_position(a)),
                target: stored(TypeId::from_position(b)),
            },
            MAPPER_ARRAY => TypeMapper::Array {
                sources: stored(list(a)),
                targets: list(b),
            },
            MAPPER_INFERENCE_FIXING => {
                TypeMapper::Deferred(DeferredMapperTargets::InferenceFixing(
                    crate::inference::InferenceContextId::from_parts(a, b),
                ))
            }
            MAPPER_INFERENCE_NON_FIXING => {
                TypeMapper::Deferred(DeferredMapperTargets::InferenceNonFixing(
                    crate::inference::InferenceContextId::from_parts(a, b),
                ))
            }
            MAPPER_EFFECTIVE_TYPE_ARGUMENTS => {
                TypeMapper::Deferred(DeferredMapperTargets::EffectiveTypeArguments {
                    node: stored(NodeId::from_position(a)),
                    type_parameters: stored(list(b)),
                })
            }
            MAPPER_FUNCTION => TypeMapper::Function(match (word >> 8) & 0xff {
                0 => FunctionMapper::Permissive,
                1 => FunctionMapper::Restrictive,
                2 => FunctionMapper::UniqueLiteral,
                3 => FunctionMapper::ReportsUnmeasurable,
                _ => FunctionMapper::ReportsUnreliable,
            }),
            MAPPER_COMPOSITE => TypeMapper::Composite {
                mapper1: stored(MapperId::from_position(a)),
                mapper2: stored(MapperId::from_position(b)),
            },
            _ => TypeMapper::Merged {
                mapper1: stored(MapperId::from_position(a)),
                mapper2: stored(MapperId::from_position(b)),
            },
        }
    }

    /// Store `mapper` with its inference lifetime `flags` in `arena`.
    pub(crate) fn alloc(
        &mut self,
        arena: &tsc_arena::LocalArena,
        mapper: TypeMapper,
        flags: u64,
    ) -> MapperId {
        use crate::inference_storage::InferenceHandle;
        let (kind, a, b) = match mapper {
            TypeMapper::Simple { source, target } => {
                (MAPPER_SIMPLE, source.position(), target.position())
            }
            TypeMapper::Array { sources, targets } => (
                MAPPER_ARRAY,
                sources.0.raw(),
                targets.map_or(0, |targets| targets.0.raw()),
            ),
            TypeMapper::Deferred(DeferredMapperTargets::InferenceFixing(context)) => {
                (MAPPER_INFERENCE_FIXING, context.index(), context.slot())
            }
            TypeMapper::Deferred(DeferredMapperTargets::InferenceNonFixing(context)) => {
                (MAPPER_INFERENCE_NON_FIXING, context.index(), context.slot())
            }
            TypeMapper::Deferred(DeferredMapperTargets::EffectiveTypeArguments {
                node,
                type_parameters,
            }) => (
                MAPPER_EFFECTIVE_TYPE_ARGUMENTS,
                node.position(),
                type_parameters.0.raw(),
            ),
            TypeMapper::Function(form) => {
                let form = match form {
                    FunctionMapper::Permissive => 0,
                    FunctionMapper::Restrictive => 1,
                    FunctionMapper::UniqueLiteral => 2,
                    FunctionMapper::ReportsUnmeasurable => 3,
                    FunctionMapper::ReportsUnreliable => 4,
                };
                (MAPPER_FUNCTION | form << 8, 0, 0)
            }
            TypeMapper::Composite { mapper1, mapper2 } => {
                (MAPPER_COMPOSITE, mapper1.position(), mapper2.position())
            }
            TypeMapper::Merged { mapper1, mapper2 } => {
                (MAPPER_MERGED, mapper1.position(), mapper2.position())
            }
        };
        let record = arena.alloc(MapperRecord {
            word: tsc_arena::ArenaCell::new(kind | (flags as u32) << MAPPER_LIFETIME_SHIFT),
            a,
            b,
            spare: 0,
        });
        self.count += 1;
        stored(MapperId::from_position(record.raw()))
    }

    /// Store `types` as a mapper list in `arena`.
    #[inline]
    pub(crate) fn store_list(
        &mut self,
        arena: &tsc_arena::LocalArena,
        types: &[TypeId],
    ) -> MapperList {
        self.list_bytes += (8 + std::mem::size_of_val(types)).next_multiple_of(8);
        MapperList(arena.alloc_list(types))
    }

    /// The parameter list and trailing this type of a reference target
    /// never change. Both handles belong to this checker's type tables.
    fn reference_sources(
        &mut self,
        tables: &tsc_types::TypeTables,
        parameters: tsc_types::TypeListId,
        this_type: TypeId,
    ) -> MapperList {
        let slot = this_type.position() as usize % self.reference_sources.len();
        if let Some((params, last, list)) = self.reference_sources[slot] {
            if (params, last) == (parameters, this_type) {
                debug_assert_eq!(
                    list.types().split_last(),
                    Some((&this_type, tables.list(parameters)))
                );
                return list;
            }
        }
        let list = self.store_with_this(&tables.arena, tables.list(parameters), this_type);
        self.reference_sources[slot] = Some((parameters, this_type, list));
        list
    }

    /// Write the reference's trailing this type directly after the prefix.
    fn store_with_this(
        &mut self,
        arena: &tsc_arena::LocalArena,
        prefix: &[TypeId],
        last: TypeId,
    ) -> MapperList {
        let len = prefix.len() + 1;
        self.list_bytes += (8 + len * std::mem::size_of::<TypeId>()).next_multiple_of(8);
        let items = (0..len).map(|i| prefix.get(i).copied().unwrap_or(last));
        MapperList(arena.alloc_list_from_iter(0, items))
    }

    /// The types of a stored mapper list.
    #[inline(always)]
    pub(crate) fn list(&self, list: MapperList) -> &'static [TypeId] {
        list.types()
    }

    /// The inference lifetime flags of `id` (see `inference_storage`).
    #[inline(always)]
    pub(crate) fn lifetime_flags(&self, id: MapperId) -> u64 {
        u64::from((Self::record(id).word.get() >> MAPPER_LIFETIME_SHIFT) & 0xff)
    }

    /// Add `flags` to the inference lifetime flags of `id`.
    #[inline]
    pub(crate) fn add_lifetime_flags(&self, id: MapperId, flags: u64) {
        let word = &Self::record(id).word;
        word.set(word.get() | (flags as u32) << MAPPER_LIFETIME_SHIFT);
    }

    /// The mappers created so far.
    pub(crate) fn len(&self) -> usize {
        self.count
    }

    /// The bytes the stored mappers and lists take in the arena.
    pub(crate) fn bytes(&self) -> usize {
        self.count * std::mem::size_of::<MapperRecord>() + self.list_bytes
    }
}

/// tsc-port: makeFunctionTypeMapper @6.0.3
/// tsc-hash: 8b8b3a8e91724e911f8633efe97f52806c560c58307f03995886eb93b37185fb
/// tsc-span: _tsc.js:63365-63367
///
/// tsc's function mappers are a closed set of checker singletons; the
/// enum names them instead of storing closures. The inference fixing
/// mappers land with M6.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FunctionMapper {
    /// 47104: `t => t.flags & TypeParameter ? wildcardType : t`.
    Permissive,
    /// 47103: `t => t.flags & TypeParameter ?
    /// getRestrictiveTypeParameter(t) : t`.
    Restrictive,
    /// 47112: `t => t.flags & TypeParameter ? uniqueLiteralType : t`
    /// (isReducibleIntersection's probe mapper).
    UniqueLiteral,
    /// tsgo reportUnmeasurableWorker (checker.go:1153-1158): sets
    /// ReportsUnmeasurable in the reliability flags when t is one of the
    /// three marker type parameters; identity otherwise.
    ReportsUnmeasurable,
    /// tsgo reportUnreliableWorker (checker.go:1146-1151): sets
    /// ReportsUnreliable on the markers; identity otherwise.
    ReportsUnreliable,
}

/// tsc TypeMapper — the six TypeMapKind shapes. A program holds millions of
/// mappers, so every shape fits in a few words (see [`MapperList`]).
#[derive(Clone, Copy, Debug)]
pub enum TypeMapper {
    /// tsc-port: makeUnaryTypeMapper @6.0.3
    /// tsc-hash: f16e43be81b2a0ab46054c6a62c222608c47514ebef557e8fdbe5fc2b022cb63
    /// tsc-span: _tsc.js:63359-63361
    Simple {
        source: TypeId,
        target: TypeId,
    },
    /// tsc-port: makeArrayTypeMapper @6.0.3
    /// tsc-hash: e011653188a06047cc1bd6668dc7b584e0756d94eb7e8a572b0cc9fe88695602
    /// tsc-span: _tsc.js:63362-63364
    ///
    /// `targets: None` is the type-eraser form (targets → anyType).
    Array {
        sources: MapperList,
        targets: Option<MapperList>,
    },
    Deferred(DeferredMapperTargets),
    Function(FunctionMapper),
    /// tsc-port: makeCompositeTypeMapper @6.0.3
    /// tsc-hash: c6357cfb91719fe9cb439c4d6b9743da0095e3f28e047b98a4e46654c02c3196
    /// tsc-span: _tsc.js:63371-63373
    Composite {
        mapper1: MapperId,
        mapper2: MapperId,
    },
    Merged {
        mapper1: MapperId,
        mapper2: MapperId,
    },
}

/// tsc intrinsicTypeKinds (46408-46414).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IntrinsicTypeKind {
    Uppercase,
    Lowercase,
    Capitalize,
    Uncapitalize,
    NoInfer,
}

/// tsrs-native: Rust enum projection of tsc's intrinsicTypeKinds map;
/// the map lookup is inline state, not a standalone tsc function.
pub(crate) fn intrinsic_type_kind(name: impl NameKey) -> Option<IntrinsicTypeKind> {
    match name.name().as_str()? {
        "Uppercase" => Some(IntrinsicTypeKind::Uppercase),
        "Lowercase" => Some(IntrinsicTypeKind::Lowercase),
        "Capitalize" => Some(IntrinsicTypeKind::Capitalize),
        "Uncapitalize" => Some(IntrinsicTypeKind::Uncapitalize),
        "NoInfer" => Some(IntrinsicTypeKind::NoInfer),
        _ => None,
    }
}

/// JS `str.toUpperCase()` — Unicode Default Case Conversion; Rust's
/// str::to_uppercase implements the same tables (including one-to-many
/// expansions like ß→SS).
fn js_to_upper_case(s: &str) -> String {
    s.to_uppercase()
}

/// JS `str.toLowerCase()` — including the Final_Sigma condition, which
/// Rust's str::to_lowercase also implements.
fn js_to_lower_case(s: &str) -> String {
    s.to_lowercase()
}

fn js_template_text_case(text: &tsc_types::TemplateText, upper: bool) -> tsc_types::TemplateText {
    let mut mapped_units = Vec::with_capacity(text.len());
    let mut scalar_run = String::new();
    let flush_run = |run: &mut String, out: &mut Vec<u16>| {
        if run.is_empty() {
            return;
        }
        let mapped = if upper {
            js_to_upper_case(run)
        } else {
            js_to_lower_case(run)
        };
        out.extend(mapped.encode_utf16());
        run.clear();
    };
    for decoded in char::decode_utf16(text.units().iter().copied()) {
        match decoded {
            Ok(ch) => scalar_run.push(ch),
            Err(error) => {
                flush_run(&mut scalar_run, &mut mapped_units);
                mapped_units.push(error.unpaired_surrogate());
            }
        }
    }
    flush_run(&mut scalar_run, &mut mapped_units);
    tsc_types::TemplateText::from_utf16_owned(mapped_units)
}

fn js_template_text_capitalize(
    text: &tsc_types::TemplateText,
    upper: bool,
) -> tsc_types::TemplateText {
    let Some((&first, rest)) = text.units().split_first() else {
        return text.clone();
    };
    if (0xD800..=0xDFFF).contains(&first) {
        return text.clone();
    }
    let first = char::from_u32(u32::from(first)).expect("non-surrogate BMP unit is a scalar");
    let mapped = if upper {
        first.to_uppercase().to_string()
    } else {
        first.to_lowercase().to_string()
    };
    let mut units = mapped.encode_utf16().collect::<Vec<_>>();
    units.extend_from_slice(rest);
    tsc_types::TemplateText::from_utf16_owned(units)
}

/// Most instantiations have no alias. Carry the uncommon inputs through
/// the eligibility checks together, without interning before the limit
/// check or losing the distinction between absent and empty arguments.
struct InstantiationAlias<'t> {
    symbol: Option<SymbolId>,
    arguments: Option<&'t [TypeId]>,
    known_arguments: Option<tsc_types::TypeListId>,
}

impl<'a> CheckerState<'a> {
    // A checked-out list belongs to this call until the callback returns.
    // Recursive instantiation checks out another list, so no borrow into a
    // growing scratch buffer crosses a recursive call. Return the allocation
    // on both successful and failed checks; only its capacity is retained.
    pub(crate) fn with_instantiation_type_list<R>(
        &mut self,
        use_list: impl FnOnce(&mut Self, &mut Vec<TypeId>) -> R,
    ) -> R {
        let mut list = self.instantiation_type_lists.pop().unwrap_or_default();
        let result = use_list(self, &mut list);
        list.clear();
        self.instantiation_type_lists.push(list);
        result
    }

    fn with_instantiation_text_list<R>(
        &mut self,
        use_list: impl FnOnce(&mut Self, &mut Vec<tsc_types::TemplateText>) -> R,
    ) -> R {
        let mut list = self.instantiation_text_lists.pop().unwrap_or_default();
        let result = use_list(self, &mut list);
        list.clear();
        self.instantiation_text_lists.push(list);
        result
    }

    fn instantiate_type_list_into(
        &mut self,
        types: tsc_types::TypeListId,
        mapper: MapperId,
        result: &mut Vec<TypeId>,
    ) -> CheckResult<()> {
        let mut types = self.tables.cursor(types);
        result.reserve(types.len());
        while let Some(ty) = types.next(&self.tables) {
            result.push(self.instantiate_type(ty, Some(mapper))?);
        }
        Ok(())
    }

    /// Visit every element once. Keep short inputs on this frame across
    /// recursive instantiations. Longer lists need a buffer only after a
    /// difference, returned even on error.
    fn with_changed_instantiation_list<R>(
        &mut self,
        source: tsc_types::TypeListId,
        mapper: MapperId,
        use_list: impl FnOnce(&mut Self, Option<&[TypeId]>) -> CheckResult<R>,
    ) -> CheckResult<R> {
        match *self.tables.list(source) {
            [] => return use_list(self, None),
            [a] => {
                let item = self.instantiate_type(a, Some(mapper))?;
                return use_list(self, (item != a).then_some(&[item]));
            }
            [a, b] => {
                let items = [
                    self.instantiate_type(a, Some(mapper))?,
                    self.instantiate_type(b, Some(mapper))?,
                ];
                return use_list(self, (items != [a, b]).then_some(&items));
            }
            _ => {}
        }
        let mut cursor = self.tables.cursor(source);
        let len = cursor.len();
        while let Some(ty) = cursor.next(&self.tables) {
            let mapped = self.instantiate_type(ty, Some(mapper))?;
            if mapped != ty {
                return self.with_instantiation_type_list(|state, result| {
                    result.reserve(len);
                    let prefix_len = len - cursor.len() - 1;
                    result.extend_from_slice(&state.tables.list(source)[..prefix_len]);
                    result.push(mapped);
                    while let Some(ty) = cursor.next(&state.tables) {
                        result.push(state.instantiate_type(ty, Some(mapper))?);
                    }
                    use_list(state, Some(result))
                });
            }
        }
        use_list(self, None)
    }

    fn with_instantiated_alias_arguments<R>(
        &mut self,
        source_arguments: Option<tsc_types::TypeListId>,
        mapper: MapperId,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
        use_arguments: impl FnOnce(&mut Self, Option<&[TypeId]>) -> CheckResult<R>,
    ) -> CheckResult<R> {
        if alias_symbol.is_some() {
            return use_arguments(self, alias_type_arguments);
        }
        match source_arguments {
            Some(arguments) => self.with_instantiation_type_list(|state, result| {
                state.instantiate_type_list_into(arguments, mapper, result)?;
                use_arguments(state, Some(result))
            }),
            None => use_arguments(self, None),
        }
    }

    /// tsrs-native: arena accessor for TypeMapper values; tsc stores
    /// mapper objects by reference.
    pub(crate) fn mapper(&self, id: MapperId) -> TypeMapper {
        self.mappers.get(id)
    }

    /// tsgo-port: TypeMapper.MapsThisOnly @7.1 (mapper.go:108-229): a
    /// simple, array, array-to-single or deferred mapper whose one source
    /// is a `this` type; never a function, merged, composite or inference
    /// mapper.
    pub(crate) fn maps_this_only(&self, mapper: MapperId) -> bool {
        let sources = match self.mapper(mapper) {
            TypeMapper::Simple { source, .. } => return self.is_this_type_parameter(source),
            TypeMapper::Array { sources, .. } => sources,
            TypeMapper::Deferred(DeferredMapperTargets::EffectiveTypeArguments {
                type_parameters,
                ..
            }) => type_parameters,
            _ => return false,
        };
        matches!(self.mapper_list(sources), &[source] if self.is_this_type_parameter(source))
    }

    /// tsrs-native: arena allocation for a TypeMapper object; tsc uses
    /// ordinary JavaScript object allocation.
    #[inline(always)]
    pub(crate) fn alloc_mapper(&mut self, mapper: TypeMapper) -> MapperId {
        let flags = self.mapper_lifetime_flags(mapper);
        self.mappers.alloc(&self.tables.arena, mapper, flags)
    }

    /// Store `types` as a mapper list (see [`MapperList`]).
    pub(crate) fn alloc_mapper_list(&mut self, types: &[TypeId]) -> MapperList {
        self.mappers.store_list(&self.tables.arena, types)
    }

    /// The types of a stored mapper list.
    pub(crate) fn mapper_list(&self, list: MapperList) -> &[TypeId] {
        self.mappers.list(list)
    }

    /// tsc-port: makeUnaryTypeMapper @6.0.3
    /// tsc-hash: f16e43be81b2a0ab46054c6a62c222608c47514ebef557e8fdbe5fc2b022cb63
    /// tsc-span: _tsc.js:63359-63361
    pub fn make_unary_type_mapper(&mut self, source: TypeId, target: TypeId) -> MapperId {
        self.alloc_mapper(TypeMapper::Simple { source, target })
    }

    /// Both eager and deferred reference members map the declared
    /// parameters followed by the this type. A reference supplying an
    /// explicit this argument already owns the full target list. Otherwise
    /// append the reference itself. Avoid materializing either temporary.
    pub(crate) fn create_reference_member_mapper(
        &mut self,
        parameters: tsc_types::TypeListId,
        this_type: TypeId,
        arguments: tsc_types::TypeListId,
        reference: TypeId,
    ) -> (Option<MapperId>, TypeId) {
        let params = self.tables.list(parameters);
        let args = self.tables.list(arguments);
        let n = params.len();
        let explicit = args.len() == n + 1;
        let this_argument = if explicit { args[n] } else { reference };
        // The identity test covers the parameter range even when an
        // error-recovery reference supplies extra arguments.
        if args.get(..n) == Some(params) && args.get(n).copied().unwrap_or(reference) == this_type {
            return (None, this_argument);
        }
        let mapper = if params.is_empty() {
            self.make_unary_type_mapper(this_type, args.first().copied().unwrap_or(reference))
        } else {
            let sources = self
                .mappers
                .reference_sources(&self.tables, parameters, this_type);
            let targets = if explicit {
                MapperList::interned(arguments)
            } else {
                self.mappers
                    .store_with_this(&self.tables.arena, args, reference)
            };
            self.alloc_mapper(TypeMapper::Array {
                sources,
                targets: Some(targets),
            })
        };
        (Some(mapper), this_argument)
    }

    /// tsc-port: makeArrayTypeMapper @6.0.3
    /// tsc-hash: e011653188a06047cc1bd6668dc7b584e0756d94eb7e8a572b0cc9fe88695602
    /// tsc-span: _tsc.js:63362-63364
    pub fn make_array_type_mapper(
        &mut self,
        sources: &[TypeId],
        targets: Option<&[TypeId]>,
    ) -> MapperId {
        let sources = self.alloc_mapper_list(sources);
        let targets = targets.map(|targets| self.alloc_mapper_list(targets));
        self.alloc_mapper(TypeMapper::Array { sources, targets })
    }

    fn make_composite_type_mapper(
        &mut self,
        merged: bool,
        mapper1: MapperId,
        mapper2: MapperId,
    ) -> MapperId {
        self.alloc_mapper(if merged {
            TypeMapper::Merged { mapper1, mapper2 }
        } else {
            TypeMapper::Composite { mapper1, mapper2 }
        })
    }

    /// tsc-port: createTypeMapper @6.0.3
    /// tsc-hash: 8e994c2bdc2b579611b4c91889ed540cb31e94e362240a01f2a3bbdd9c9bcc06
    /// tsc-span: _tsc.js:63324-63326
    pub fn create_type_mapper(
        &mut self,
        sources: &[TypeId],
        targets: Option<&[TypeId]>,
    ) -> MapperId {
        if sources.len() == 1 {
            let target = match targets {
                Some(targets) => targets[0],
                None => self.tables.intrinsics.any,
            };
            self.make_unary_type_mapper(sources[0], target)
        } else {
            self.make_array_type_mapper(sources, targets)
        }
    }

    /// The instantiation already has both lists. Keep the usual fresh
    /// mapper identity and the single-parameter representation.
    fn create_type_mapper_from_lists(
        &mut self,
        parameters: tsc_types::TypeListId,
        arguments: tsc_types::TypeListId,
    ) -> MapperId {
        let sources = MapperList::interned(parameters);
        let targets = MapperList::interned(arguments);
        if let &[source] = sources.types() {
            return self.make_unary_type_mapper(source, targets.types()[0]);
        }
        self.alloc_mapper(TypeMapper::Array {
            sources,
            targets: Some(targets),
        })
    }

    /// A conditional root is append-only and its outer parameters are
    /// immutable for the lifetime of the checker, including across rollback.
    pub(crate) fn create_conditional_mapper(
        &mut self,
        root: tsc_types::ConditionalRootId,
        targets: &[TypeId],
        interned_targets: Option<tsc_types::TypeListId>,
    ) -> MapperId {
        let sources = self
            .tables
            .conditional_root(root)
            .outer_type_parameters
            .as_deref()
            .expect("parameters counted above");
        if sources.len() == 1 {
            return self.make_unary_type_mapper(sources[0], targets[0]);
        }
        let slot = root.position() as usize % self.mappers.conditional_sources.len();
        let sources = match self.mappers.conditional_sources[slot] {
            Some((id, list)) if id == root => {
                debug_assert_eq!(list.types(), sources);
                list
            }
            _ => {
                let list = self.mappers.store_list(&self.tables.arena, sources);
                self.mappers.conditional_sources[slot] = Some((root, list));
                list
            }
        };
        // The conditional-instantiation key already owns these arguments.
        // A tail call without a key still needs its own stable copy.
        let targets = match interned_targets {
            Some(id) => {
                debug_assert_eq!(self.tables.list(id), targets);
                MapperList::interned(id)
            }
            None => self.alloc_mapper_list(targets),
        };
        self.alloc_mapper(TypeMapper::Array {
            sources,
            targets: Some(targets),
        })
    }

    /// tsc-port: createTypeEraser @6.0.3
    /// tsc-hash: 014992554244c1b0a4881215b101a857c3e6aa9b7b7a79832eff6a1f6935da8d
    /// tsc-span: _tsc.js:63374-63380
    pub fn create_type_eraser(&mut self, sources: &[TypeId]) -> MapperId {
        self.create_type_mapper(sources, None)
    }

    /// tsgo getNonDistributedTypeParameter (checker.go:23465-23470): the
    /// original of a distributed type parameter, else the type itself.
    pub(crate) fn get_non_distributed_type_parameter(&self, ty: TypeId) -> TypeId {
        // No distributed type parameter exists until a conditional type
        // creates one; skip the type read until then.
        if self.distributed_type_parameters.is_empty() {
            return ty;
        }
        match self.tables.type_of(ty).data {
            TypeData::TypeParameter {
                is_distributed: true,
                constraint: Some(original),
                ..
            } => original,
            _ => ty,
        }
    }

    /// tsgo getMappedType (mapper.go:40-42): a distributed type parameter
    /// is mapped by its original. The mapper's own recursion
    /// (`map_type_with_mapper`) maps what it is given, as tsgo's
    /// `TypeMapper.Map` does.
    pub fn get_mapped_type(&mut self, ty: TypeId, mapper: MapperId) -> CheckResult<TypeId> {
        let ty = self.get_non_distributed_type_parameter(ty);
        self.map_type_with_mapper(ty, mapper)
    }

    /// tsgo mapTypeWithCompositeMapper (mapper.go): apply the stored and
    /// incoming mappers directly to one type argument.
    #[inline]
    fn map_type_with_composite_mapper(
        &mut self,
        ty: TypeId,
        mapper1: Option<MapperId>,
        mapper2: MapperId,
    ) -> CheckResult<TypeId> {
        let Some(mapper1) = mapper1 else {
            return self.get_mapped_type(ty, mapper2);
        };
        let mapped = self.get_mapped_type(ty, mapper1)?;
        if mapped != ty {
            self.instantiate_type(mapped, Some(mapper2))
        } else {
            self.get_mapped_type(ty, mapper2)
        }
    }

    /// tsc-port: getMappedType @6.0.3
    /// tsc-hash: 1de145bdc6a4fc936f2d547c707305081eede73870da72023bc151fa83e65252
    /// tsc-span: _tsc.js:63327-63358
    #[inline(always)]
    fn map_type_with_mapper(&mut self, ty: TypeId, mapper: MapperId) -> CheckResult<TypeId> {
        self.profile_ops[crate::line_profile::OP_MAPPED] += 1;
        if MapperStore::is_direct(mapper) {
            return Ok(self.map_with_direct_mapper(ty, self.mappers.get(mapper)));
        }
        self.map_indirect_type(ty, mapper)
    }

    /// Recursive, deferred and function mappers can enter the checker again.
    #[inline(never)]
    fn map_indirect_type(&mut self, ty: TypeId, mapper: MapperId) -> CheckResult<TypeId> {
        match self.mappers.get(mapper) {
            TypeMapper::Composite { mapper1, mapper2 } => {
                self.apply_composite_mapper(ty, mapper1, mapper2)
            }
            TypeMapper::Merged { mapper1, mapper2 } => {
                let t1 = self.map_type_with_mapper(ty, mapper1)?;
                self.map_type_with_mapper(t1, mapper2)
            }
            mapper => self.map_type_with_non_leaf_mapper(ty, mapper),
        }
    }

    /// A mapper known to read only its own source and target records.
    #[inline(always)]
    fn map_with_direct_mapper(&self, ty: TypeId, mapper: TypeMapper) -> TypeId {
        match mapper {
            TypeMapper::Simple { source, target } => {
                if ty == source {
                    target
                } else {
                    ty
                }
            }
            TypeMapper::Array { sources, targets } => {
                let Some(index) = self
                    .mapper_list(sources)
                    .iter()
                    .position(|&source| source == ty)
                else {
                    return ty;
                };
                match targets {
                    Some(targets) => self.mapper_list(targets)[index],
                    None => self.tables.intrinsics.any,
                }
            }
            _ => unreachable!("direct mapper"),
        }
    }

    /// Keep the deferred and function mapper bodies off the common dispatch path.
    #[inline(never)]
    fn map_type_with_non_leaf_mapper(
        &mut self,
        ty: TypeId,
        mapper: TypeMapper,
    ) -> CheckResult<TypeId> {
        match mapper {
            TypeMapper::Simple { .. }
            | TypeMapper::Array { .. }
            | TypeMapper::Merged { .. }
            | TypeMapper::Composite { .. } => {
                unreachable!("mapper handled at entry")
            }
            // 63341-63350: linear source scan, thunk on match,
            // identity otherwise. The scan reads the mapper pair's
            // creation-time sources capture (`mapper_sources`, tsc's
            // makeDeferredTypeMapper snapshot) — object-identical to
            // tsc, including after 7.4's mergeInferences slot
            // rewrites.
            TypeMapper::Deferred(targets) => match targets {
                DeferredMapperTargets::InferenceFixing(context) => {
                    let index = self
                        .inference_context(context)
                        .mapper_sources
                        .iter()
                        .position(|&source| source == ty);
                    match index {
                        Some(index) => self.fixing_mapper_target(context, index),
                        None => Ok(ty),
                    }
                }
                DeferredMapperTargets::InferenceNonFixing(context) => {
                    let index = self
                        .inference_context(context)
                        .mapper_sources
                        .iter()
                        .position(|&source| source == ty);
                    match index {
                        Some(index) => self.non_fixing_mapper_target(context, index),
                        None => Ok(ty),
                    }
                }
                DeferredMapperTargets::EffectiveTypeArguments {
                    node,
                    type_parameters,
                } => {
                    let type_parameters = self.mapper_list(type_parameters);
                    let Some(index) = type_parameters.iter().position(|&source| source == ty)
                    else {
                        return Ok(ty);
                    };
                    let type_parameters = type_parameters.to_vec();
                    self.get_effective_type_argument_at_index(node, &type_parameters, index)
                }
            },
            TypeMapper::Function(kind) => {
                if self
                    .tables
                    .flags_of(ty)
                    .intersects(TypeFlags::TYPE_PARAMETER)
                {
                    Ok(match kind {
                        FunctionMapper::Permissive => self.tables.intrinsics.wildcard,
                        FunctionMapper::Restrictive => self.get_restrictive_type_parameter(ty),
                        FunctionMapper::UniqueLiteral => self.tables.intrinsics.unique_literal,
                        FunctionMapper::ReportsUnmeasurable => {
                            self.report_reliability_if_marker(
                                ty,
                                tsc_types::RelationComparisonResult::REPORTS_UNMEASURABLE,
                            );
                            ty
                        }
                        FunctionMapper::ReportsUnreliable => {
                            self.report_reliability_if_marker(
                                ty,
                                tsc_types::RelationComparisonResult::REPORTS_UNRELIABLE,
                            );
                            ty
                        }
                    })
                } else {
                    Ok(ty)
                }
            }
        }
    }

    /// Map the given input through both parts of a composite. A changed
    /// left result needs full instantiation through the right mapper.
    fn apply_composite_mapper(
        &mut self,
        ty: TypeId,
        first: MapperId,
        second: MapperId,
    ) -> CheckResult<TypeId> {
        let mapped = self.map_type_with_mapper(ty, first)?;
        if mapped == ty {
            self.map_type_with_mapper(ty, second)
        } else {
            self.instantiate_type(mapped, Some(second))
        }
    }

    /// Conditional keys use the composite only for this application. Count
    /// its dispatch and normalize its input once, as for an allocated mapper.
    pub(crate) fn map_conditional_parameter(
        &mut self,
        ty: TypeId,
        first: Option<MapperId>,
        second: MapperId,
    ) -> CheckResult<TypeId> {
        let ty = self.get_non_distributed_type_parameter(ty);
        if let Some(first) = first {
            self.profile_ops[crate::line_profile::OP_MAPPED] += 1;
            self.apply_composite_mapper(ty, first, second)
        } else {
            self.map_type_with_mapper(ty, second)
        }
    }

    /// tsc-port: combineTypeMappers @6.0.3
    /// tsc-hash: afd8901717a4640c86d0d1d4c35109c36299437179ae750f488332fbf369d447
    /// tsc-span: _tsc.js:63388-63390
    pub fn combine_type_mappers(
        &mut self,
        mapper1: Option<MapperId>,
        mapper2: MapperId,
    ) -> MapperId {
        match mapper1 {
            Some(mapper1) => self.make_composite_type_mapper(false, mapper1, mapper2),
            None => mapper2,
        }
    }

    /// tsc-port: mergeTypeMappers @6.0.3
    /// tsc-hash: a0a8887e865c76ba68e96a6afc6cf0e7936b3269cf9844f78846d137571acb16
    /// tsc-span: _tsc.js:63391-63393
    pub fn merge_type_mappers(&mut self, mapper1: Option<MapperId>, mapper2: MapperId) -> MapperId {
        match mapper1 {
            Some(mapper1) => self.make_composite_type_mapper(true, mapper1, mapper2),
            None => mapper2,
        }
    }

    /// tsc-port: prependTypeMapping @6.0.3
    /// tsc-hash: aab8559e2938956f9e9fbc2ff25806323c347936f444603d2d4b55be36238652
    /// tsc-span: _tsc.js:63394-63396
    pub fn prepend_type_mapping(
        &mut self,
        source: TypeId,
        target: TypeId,
        mapper: Option<MapperId>,
    ) -> MapperId {
        // tsgo maps the original of a distributed source (mapper.go:76-81).
        let source = self.get_non_distributed_type_parameter(source);
        match mapper {
            None => self.make_unary_type_mapper(source, target),
            Some(mapper) => {
                let unary = self.make_unary_type_mapper(source, target);
                self.make_composite_type_mapper(true, unary, mapper)
            }
        }
    }

    /// tsc-port: appendTypeMapping @6.0.3
    /// tsc-hash: e13fb7a80b5ebb373bb478fed8bed0df0ce7d9ec9df7bb4fed127c989674ff95
    /// tsc-span: _tsc.js:63397-63399
    pub fn append_type_mapping(
        &mut self,
        mapper: Option<MapperId>,
        source: TypeId,
        target: TypeId,
    ) -> MapperId {
        // tsgo maps the original of a distributed source (mapper.go:83-88).
        let source = self.get_non_distributed_type_parameter(source);
        match mapper {
            None => self.make_unary_type_mapper(source, target),
            Some(mapper) => {
                let unary = self.make_unary_type_mapper(source, target);
                self.make_composite_type_mapper(true, mapper, unary)
            }
        }
    }

    /// The raw `TypeParameter.constraint` field read: the inline
    /// constraint of tables-synthesized markers, else the lazy links
    /// slot (unresolved = tsc's undefined).
    fn type_parameter_constraint_raw(&self, tp: TypeId) -> Option<TypeId> {
        if let TypeData::TypeParameter {
            constraint: Some(inline),
            ..
        } = self.tables.type_of(tp).data
        {
            return Some(inline);
        }
        self.links
            .read_ty(tp, |links| links.type_parameter_constraint.resolved())
    }

    /// tsc-port: getRestrictiveTypeParameter @6.0.3
    /// tsc-hash: c2334c93091b888b0c243802f8a3d5f93ea4d609adc1b3fcca6b40ec4b4c0009
    /// tsc-span: _tsc.js:63400-63402
    fn get_restrictive_type_parameter(&mut self, tp: TypeId) -> TypeId {
        let raw_constraint = self.type_parameter_constraint_raw(tp);
        let unconstrained = (raw_constraint.is_none()
            && self.get_constraint_declaration(tp).is_none())
            || raw_constraint == Some(self.no_constraint_type);
        if unconstrained {
            return tp;
        }
        if let Some(cached) = self
            .links
            .type_cold()
            .restrictive_instantiation
            .resolved(tp)
        {
            return cached;
        }
        let symbol = self.tables.type_of(tp).symbol;
        let restrictive = self.tables.create_type(
            TypeFlags::TYPE_PARAMETER,
            TypeData::TypeParameter {
                is_this_type: false,
                is_distributed: false,
                constraint: None,
                target: None,
                mapper: None,
            },
        );
        self.tables.type_mut(restrictive).symbol = symbol;
        let no_constraint = self.no_constraint_type;
        self.links
            .set_fresh_type_parameter_constraint(restrictive, no_constraint);
        self.links
            .set_type_restrictive_instantiation(self.speculation_depth, tp, restrictive);
        restrictive
    }

    /// tsc-port: cloneTypeParameter @6.0.3
    /// tsc-hash: 58e94c72a583540b7fe44cf0ef3d87bba03057b16a1dd4601531b4a1294ed633
    /// tsc-span: _tsc.js:63403-63407
    pub(crate) fn clone_type_parameter(&mut self, type_parameter: TypeId) -> TypeId {
        let symbol = self.tables.type_of(type_parameter).symbol;
        let result = self.tables.create_type(
            TypeFlags::TYPE_PARAMETER,
            TypeData::TypeParameter {
                is_this_type: false,
                is_distributed: false,
                constraint: None,
                target: Some(type_parameter),
                mapper: None,
            },
        );
        self.tables.type_mut(result).symbol = symbol;
        result
    }

    /// tsrs-native: Rust storage adapter for tsc's direct
    /// `syntheticParam.constraint = ...` write in reportErrorResults.
    pub(crate) fn set_cloned_type_parameter_constraint(
        &mut self,
        type_parameter: TypeId,
        value: TypeId,
    ) {
        match &mut self.tables.type_mut(type_parameter).data {
            TypeData::TypeParameter { constraint, .. } => {
                debug_assert!(
                    constraint.is_none(),
                    "a cloned type-parameter constraint is initialized once"
                );
                *constraint = Some(value);
            }
            _ => unreachable!("cloneTypeParameter always creates a type parameter"),
        }
    }

    /// tsc-port: instantiateSignature @6.0.3
    /// tsc-hash: 1019f1062e6618574f9157950b306ca478b25c9add481fbc52a3513576d9ef08
    /// tsc-span: _tsc.js:63411-63435
    pub fn instantiate_signature(
        &mut self,
        signature: SignatureId,
        mapper: MapperId,
        erase_type_parameters: bool,
    ) -> CheckResult<SignatureId> {
        // Copy scalar fields before instantiating anything that can grow the signature arena.
        let source = self.signature_of(signature);
        let (declaration, flags, source_this_parameter, min_argument_count, from_method) = (
            source.declaration,
            source.flags,
            source.this_parameter,
            source.min_argument_count(),
            source.is_from_method(),
        );
        let isolated_signature_kind = source.isolated_signature_kind();
        let type_parameter_count = source.type_parameters().map(|list| list.len());
        let mut mapper = mapper;
        let mut fresh_type_parameters: Option<Vec<TypeId>> = None;
        if let Some(count) = type_parameter_count {
            if !erase_type_parameters {
                let mut fresh: Vec<TypeId> = Vec::with_capacity(count);
                let fresh_mapper = if count == 1 {
                    let original = self
                        .signature_of(signature)
                        .type_parameters()
                        .expect("counted above")[0];
                    let clone = self.clone_type_parameter(original);
                    fresh.push(clone);
                    self.make_unary_type_mapper(original, clone)
                } else {
                    for index in 0..count {
                        let tp = self
                            .signature_of(signature)
                            .type_parameters()
                            .expect("counted above")[index];
                        fresh.push(self.clone_type_parameter(tp));
                    }
                    let sources = tsc_types::TypeListCopy::new(
                        self.signature_of(signature)
                            .type_parameters()
                            .expect("counted above"),
                    );
                    self.create_type_mapper(&sources, Some(&fresh))
                };
                mapper = self.combine_type_mappers(Some(fresh_mapper), mapper);
                self.retain_inference_mapper(Some(mapper));
                for &tp in &fresh {
                    self.tables.set_type_parameter_mapper(tp, mapper);
                }
                fresh_type_parameters = Some(fresh);
            }
        }
        let has_symbols =
            source_this_parameter.is_some() || !self.signature_of(signature).parameters.is_empty();
        let maps_this_only = has_symbols && self.maps_this_only(mapper);
        let this_parameter = source_this_parameter
            .map(|this| self.instantiate_symbol_in_batch(this, mapper, maps_this_only));
        let parameters: Box<[SymbolId]> = match *self.signature_of(signature).parameters {
            [one] => Box::new([self.instantiate_symbol_in_batch(one, mapper, maps_this_only)]),
            [first, second] => Box::new([
                self.instantiate_symbol_in_batch(first, mapper, maps_this_only),
                self.instantiate_symbol_in_batch(second, mapper, maps_this_only),
            ]),
            ref longer => {
                let count = longer.len();
                let mut parameters = Vec::with_capacity(count);
                for index in 0..count {
                    let parameter = self.signature_of(signature).parameters[index];
                    parameters.push(self.instantiate_symbol_in_batch(
                        parameter,
                        mapper,
                        maps_this_only,
                    ));
                }
                parameters.into_boxed_slice()
            }
        };
        let result = {
            let mut signature_data = crate::state::Signature::new();
            signature_data.declaration = declaration;
            signature_data.flags = flags & SignatureFlags::PROPAGATING_FLAGS;
            signature_data.set_type_parameters(fresh_type_parameters.map(Vec::into_boxed_slice));
            signature_data.set_parameters(parameters);
            signature_data.this_parameter = this_parameter;
            signature_data.set_min_argument_count(min_argument_count);
            signature_data.set_from_method(from_method);
            signature_data.target = Some(signature);
            signature_data.mapper = Some(mapper);
            signature_data.set_isolated_signature_kind(isolated_signature_kind);
            signature_data
        };
        Ok(self.alloc_signature(result))
    }

    /// tsgo-port: Checker.instantiateSymbol @7.1 (checker.go:21166-21200).
    ///
    /// A symbol free of `this` references is its own instantiation under a
    /// mapper of the `this` type only (an interface's members and their
    /// signatures' parameters, as `I<this>` instantiates them), as is a
    /// symbol whose resolved type cannot contain type variables.
    pub fn instantiate_symbol(&mut self, symbol: SymbolId, mapper: MapperId) -> SymbolId {
        self.instantiate_symbol_in_batch(symbol, mapper, self.maps_this_only(mapper))
    }

    pub(crate) fn instantiate_symbol_in_batch(
        &mut self,
        symbol: SymbolId,
        mapper: MapperId,
        maps_this_only: bool,
    ) -> SymbolId {
        if self.symbol_unaffected_by_instantiation(symbol, mapper, maps_this_only) {
            return symbol;
        }
        self.new_instantiated_symbol(symbol, mapper)
    }

    pub(crate) fn symbol_unaffected_by_instantiation(
        &mut self,
        symbol: SymbolId,
        mapper: MapperId,
        maps_this_only: bool,
    ) -> bool {
        debug_assert_eq!(maps_this_only, self.maps_this_only(mapper));
        if maps_this_only && self.is_thisless(symbol) {
            return true;
        }
        let links = self.links.symbol(symbol);
        if let Some(cached_type) = links.type_of_symbol.resolved() {
            if !self.could_contain_type_variables(cached_type) {
                if !self
                    .symbol_flags(symbol)
                    .intersects(SymbolFlags::SET_ACCESSOR)
                {
                    return true;
                }
                // 63442-63444: set accessors also need a var-free
                // writeType before the fast path applies.
                if let Some(write_type) = self.links.symbol_cold().write_type.resolved(symbol) {
                    if !self.could_contain_type_variables(write_type) {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub(crate) fn new_instantiated_symbol(
        &mut self,
        symbol: SymbolId,
        mapper: MapperId,
    ) -> SymbolId {
        let mut symbol = symbol;
        let mut mapper = mapper;
        let mut source_links = self.links.transient_symbol(symbol);
        if let Some(wrapper) =
            source_links.filter(|links| links.check_flags.intersects(CheckFlags::INSTANTIATED))
        {
            symbol = wrapper
                .target
                .expect("Instantiated check flag implies links.target");
            mapper = self.combine_type_mappers(wrapper.mapper, mapper);
            source_links = self.links.transient_symbol(symbol);
        }
        perf::bump(PerfCounter::LinksSymbolReads);
        let (source_check_flags, name_type) = source_links
            .map(|links| (links.check_flags, links.name_type))
            .unwrap_or_default();
        let check_flags = CheckFlags::INSTANTIATED
            | CheckFlags::from_bits(
                source_check_flags.bits()
                    & (CheckFlags::READONLY
                        | CheckFlags::LATE
                        | CheckFlags::OPTIONAL_PARAMETER
                        | CheckFlags::REST_PARAMETER)
                        .bits(),
            );
        let result = self.binder.create_instantiated_symbol(symbol);
        self.retain_inference_mapper(Some(mapper));
        self.links.set_symbol_instantiation_links(
            self.speculation_depth,
            result,
            symbol,
            mapper,
            name_type,
            check_flags,
        );
        result
    }

    /// tsc-port: getObjectTypeInstantiation @6.0.3
    /// tsc-hash: fb17fb2693f1b9664336314c08f11b85b999e573f3a4b070da39a7b35e99a791
    /// tsc-span: _tsc.js:63463-63517
    ///
    /// The worker passes the originating node of references and instantiation expressions.
    fn get_object_type_instantiation(
        &mut self,
        ty: TypeId,
        object_flags: ObjectFlags,
        node: Option<NodeId>,
        mapper: MapperId,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<TypeId> {
        let is_reference = object_flags.intersects(ObjectFlags::REFERENCE);
        let declaration = if object_flags
            .intersects(ObjectFlags::REFERENCE | ObjectFlags::INSTANTIATION_EXPRESSION_TYPE)
        {
            node.expect(
                "deferred references and instantiation expressions carry their originating node",
            )
        } else {
            let symbol = self
                .tables
                .type_of(ty)
                .symbol
                .expect("anonymous type instantiation requires a symbol");
            self.binder
                .symbol(symbol)
                .first_declaration()
                .expect("couldContainTypeVariables demands declarations")
        };
        let target = if is_reference {
            // 63466: the canonical deferred reference cached on the
            // node hosts the instantiations map.
            match self
                .links
                .node_fields(declaration)
                .resolved_type()
                .resolved()
            {
                Some(target) => target,
                None => {
                    // The node's cache was unwound with a discarded
                    // speculative candidate while this reference, created
                    // in that candidate, stayed reachable (a signature's
                    // resolved return type, for one). Resolving the node
                    // again re-creates and caches the canonical reference,
                    // as if the candidate had never resolved it; tsc never
                    // unwinds, so its cache is always present here.
                    let resolved = self.get_type_from_type_node(declaration)?;
                    self.links
                        .node_fields(declaration)
                        .resolved_type()
                        .resolved()
                        .unwrap_or(resolved)
                }
            }
        } else if object_flags.intersects(ObjectFlags::INSTANTIATED) {
            match &self.tables.type_of(ty).data {
                TypeData::Mapped(mapped) => mapped
                    .target
                    .expect("instantiated mapped types carry their target"),
                TypeData::Object {
                    instantiated_target,
                    ..
                } => instantiated_target.expect("Instantiated object flag implies its target"),
                _ => unreachable!("an instantiated object type is a mapped type or an object"),
            }
        } else {
            ty
        };
        // The outer type parameters as an interned list: the cache, the
        // seeded self key and the loop below read it without a copy.
        let type_parameters = match self.links.node_outer_type_parameters(declaration) {
            Some(cached) => cached,
            None => {
                let mut outer = self
                    .get_outer_type_parameters(declaration, /*include_this_types*/ true)?
                    .unwrap_or_default();
                if self.is_js_constructor(declaration) {
                    let template_tag_parameters =
                        self.get_type_parameters_from_declaration(declaration)?;
                    for parameter in template_tag_parameters {
                        if !outer.contains(&parameter) {
                            outer.push(parameter);
                        }
                    }
                }
                // 63481: `target.objectFlags & (Reference |
                // InstantiationExpressionType) || target.symbol.flags &
                // Method || ... & TypeLiteral` — the symbol read is
                // short-circuited away for references (tuple-target
                // deferred references have no symbol).
                let filter_applies = (self.tables.object_flags_of(target).intersects(
                    ObjectFlags::REFERENCE | ObjectFlags::INSTANTIATION_EXPRESSION_TYPE,
                ) || {
                    let target_symbol = self
                        .tables
                        .type_of(target)
                        .symbol
                        .expect("non-reference instantiation targets carry their symbol");
                    self.symbol_flags(target_symbol)
                        .intersects(SymbolFlags::METHOD)
                        || self
                            .symbol_flags(target_symbol)
                            .intersects(SymbolFlags::TYPE_LITERAL)
                }) && self.tables.alias_type_argument_list(target).is_none();
                if filter_applies {
                    let declarations;
                    let candidates = if object_flags.intersects(
                        ObjectFlags::REFERENCE | ObjectFlags::INSTANTIATION_EXPRESSION_TYPE,
                    ) {
                        std::slice::from_ref(&declaration)
                    } else {
                        let symbol = self
                            .tables
                            .type_of(ty)
                            .symbol
                            .expect("anonymous type instantiation requires a symbol");
                        declarations = self.binder.symbol(symbol).declaration_list();
                        &declarations[..]
                    };
                    let mut kept = 0;
                    for index in 0..outer.len() {
                        let parameter = outer[index];
                        for &candidate in candidates {
                            if self.is_type_parameter_possibly_referenced(parameter, candidate)? {
                                outer[kept] = parameter;
                                kept += 1;
                                break;
                            }
                        }
                    }
                    outer.truncate(kept);
                }
                let list = self.tables.intern_type_list(&outer);
                self.links.set_node_outer_type_parameters(declaration, list);
                list
            }
        };
        if type_parameters == self.tables.empty_type_list() {
            return Ok(ty);
        }
        // `type.mapper` (63485): the deferred-reference mapper for
        // references, the instantiation mapper for anonymous shells.
        let type_mapper = if is_reference {
            *self.links.type_cold().deferred_mapper.get(ty)
        } else {
            match &self.tables.type_of(ty).data {
                TypeData::Mapped(mapped) => mapped.mapper,
                TypeData::Object {
                    instantiated_mapper,
                    ..
                } => *instantiated_mapper,
                _ => None,
            }
        };
        self.with_instantiation_type_list(|state, type_arguments| {
            let mut parameters = state.tables.cursor(type_parameters);
            type_arguments.reserve(parameters.len());
            while let Some(tp) = parameters.next(&state.tables) {
                type_arguments.push(state.map_type_with_composite_mapper(
                    tp,
                    type_mapper,
                    mapper,
                )?);
            }
            let new_alias_symbol = alias_symbol.or(state.tables.alias_symbol(ty));
            state.with_instantiated_alias_arguments(
                state.tables.alias_type_argument_list(ty),
                mapper,
                alias_symbol,
                alias_type_arguments,
                |state, new_alias_type_arguments| {
                    // 63489-63492: the target's instantiations map is seeded with
                    // itself under its own type-parameter list id (the interned ids
                    // directly: the same key instantiation_key would build) — the
                    // first time the target is instantiated, as tsc seeds the map
                    // it creates then.
                    state.tables.instantiation_seed(target, |tables| {
                        let target_alias_symbol = tables.alias_symbol(target);
                        tsc_types::InstantiationKey {
                            arguments: type_parameters,
                            alias_symbol: target_alias_symbol,
                            alias_arguments: target_alias_symbol
                                .and(tables.alias_type_argument_list(target)),
                            single_signature: false,
                        }
                    });
                    // The plain key - no alias, no single-signature mark - of
                    // one or two arguments is answered by the map's front from
                    // the arguments themselves: no list is interned for a type
                    // that exists.
                    let single_signature =
                        object_flags.intersects(ObjectFlags::SINGLE_SIGNATURE_TYPE);
                    let plain_key = new_alias_symbol.is_none() && !single_signature;
                    if plain_key {
                        if let Some(existing) =
                            state.tables.instantiation_front_get(target, type_arguments)
                        {
                            return Ok(existing);
                        }
                    }
                    let lookup = state.tables.lookup_instantiation(
                        target,
                        type_arguments,
                        new_alias_symbol,
                        new_alias_type_arguments,
                        single_signature,
                    );
                    perf::bump(PerfCounter::InstantiationLookups);
                    let miss = match lookup {
                        Ok(existing) => {
                            perf::bump(PerfCounter::InstantiationHits);
                            if plain_key {
                                state.tables.instantiation_front_put(
                                    target,
                                    type_arguments,
                                    existing,
                                );
                            }
                            return Ok(existing);
                        }
                        Err(miss) => miss,
                    };
                    debug_assert_eq!(
                        state.tables.list(miss.arguments()),
                        type_arguments.as_slice()
                    );
                    let mut new_mapper =
                        state.create_type_mapper_from_lists(type_parameters, miss.arguments());
                    // 63496-63498: a SingleSignatureType target (isolated
                    // signature types — constructible since 7.4's contextual
                    // re-key and higher-order paths made getOrCreateTypeFrom-
                    // Signature reachable) chains the INCOMING mapper behind the
                    // fresh pair mapper (tsc's `&& mapper` guard is vacuous here:
                    // instantiateType never dispatches without one).
                    if state
                        .tables
                        .object_flags_of(target)
                        .intersects(ObjectFlags::SINGLE_SIGNATURE_TYPE)
                    {
                        new_mapper = state.combine_type_mappers(Some(new_mapper), mapper);
                    }
                    let target_object_flags = state.tables.object_flags_of(target);
                    let result = if target_object_flags.intersects(ObjectFlags::REFERENCE) {
                        // 63499: a fresh deferred reference over the SAME node with
                        // the instantiation mapper — `type.target`/`type.node`, not
                        // the canonical target's.
                        let reference_target = state.tables.reference_target(ty);
                        state.create_deferred_type_reference(
                            reference_target,
                            declaration,
                            Some(new_mapper),
                            new_alias_symbol,
                            new_alias_type_arguments,
                        )?
                    } else if target_object_flags.intersects(ObjectFlags::MAPPED) {
                        state.instantiate_mapped_type(
                            target,
                            new_mapper,
                            new_alias_symbol,
                            new_alias_type_arguments,
                        )?
                    } else {
                        state.instantiate_anonymous_type(
                            target,
                            new_mapper,
                            new_alias_symbol,
                            new_alias_type_arguments,
                        )?
                    };
                    state.tables.publish_instantiation(miss, result);
                    if plain_key {
                        state
                            .tables
                            .instantiation_front_put(target, type_arguments, result);
                    }
                    // 63503-63514: propagate couldContainTypeVariables over the
                    // type arguments onto the result's memo bits.
                    let result_object_flags = state.tables.object_flags_of(result);
                    if state
                        .tables
                        .flags_of(result)
                        .intersects(TypeFlags::OBJECT_FLAGS_TYPE)
                        && !result_object_flags
                            .intersects(ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED)
                    {
                        let mut result_could_contain = false;
                        for &argument in type_arguments.iter() {
                            if state.could_contain_type_variables(argument) {
                                result_could_contain = true;
                                break;
                            }
                        }
                        let latest = state.tables.object_flags_of(result);
                        if !latest.intersects(ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED) {
                            let updated = if latest.intersects(
                                ObjectFlags::MAPPED
                                    | ObjectFlags::ANONYMOUS
                                    | ObjectFlags::REFERENCE,
                            ) {
                                latest.bits()
                                    | ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED.bits()
                                    | if result_could_contain {
                                        ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES.bits()
                                    } else {
                                        0
                                    }
                            } else if !result_could_contain {
                                latest.bits()
                                    | ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED.bits()
                            } else {
                                latest.bits()
                            };
                            state.tables.type_mut(result).object_flags =
                                ObjectFlags::from_bits(updated);
                        }
                    }
                    Ok(result)
                },
            )
        })
    }

    /// tsc-port: maybeTypeParameterReference @6.0.3
    /// tsc-hash: 8b10b6ebcc2a9a9cfe7c3f4febb9da66c043ae20805930219affb8e2856bfaa9
    /// tsc-span: _tsc.js:63518-63520
    fn maybe_type_parameter_reference(&self, node: NodeId) -> bool {
        let Some(parent) = self.parent_of(node) else {
            return true;
        };
        match self.data_of(parent) {
            NodeData::TypeReference(data) if self.kind_of(parent) == SyntaxKind::TypeReference => {
                !(data.type_arguments.is_some() && data.type_name == Some(node))
            }
            NodeData::ImportType(data) if self.kind_of(parent) == SyntaxKind::ImportType => {
                !(data.type_arguments.is_some() && data.qualifier == Some(node))
            }
            _ => true,
        }
    }

    /// tsc-port: isTypeParameterPossiblyReferenced @6.0.3
    /// tsc-hash: d81c8461734d2002d8f9c657319d9f1aa8c55019b3278723ea0de45f6c917f1f
    /// tsc-span: _tsc.js:63521-63562
    pub(crate) fn is_type_parameter_possibly_referenced(
        &mut self,
        tp: TypeId,
        node: NodeId,
    ) -> CheckResult<bool> {
        let symbol = self.tables.type_of(tp).symbol;
        let declarations = symbol
            .map(|symbol| self.binder.symbol(symbol).declaration_list())
            .unwrap_or_default();
        if declarations.len() != 1 {
            return Ok(true);
        }
        let container = match self.parent_of(declarations[0]) {
            // tsgo's reparser moves a `@template` type parameter under the
            // declaration it belongs to (the function, class, typedef,
            // callback or overload signature), so a node inside one of that
            // declaration's reparsed JSDoc types walks up to it.
            Some(tag) if self.kind_of(tag) == SyntaxKind::JSDocTemplateTag => self
                .effective_container_for_jsdoc_template_tag(tag)
                .or(Some(tag)),
            other => other,
        };
        let mut n = Some(node);
        while n != container {
            let Some(current) = n else {
                return Ok(true);
            };
            if self.kind_of(current) == SyntaxKind::Block {
                return Ok(true);
            }
            if self.kind_of(current) == SyntaxKind::ConditionalType {
                let Some(data) = self.record_of(current).as_conditional_type() else {
                    unreachable!("ConditionalType kind implies payload");
                };
                if let Some(extends_type) = data.extends_type {
                    if self.contains_reference(tp, extends_type)? {
                        return Ok(true);
                    }
                }
            }
            // tsgo's reparser puts a hosted tag's types under the function
            // the comment's host declares (a `const f = (…) => …`'s
            // initializer), so a node in such a type walks up into that
            // function, not the statement: a `@param {(p: X) => T}`'s `X`
            // of a generic arrow does not reference `T` (its instantiation
            // fixed `T` to `any` before the callback's return could be
            // inferred — webpack's `readSource`).
            n = if self.kind_of(current) == SyntaxKind::JSDoc {
                self.parent_of(current).map(|host| {
                    tsc_binder::hosted::function_like_host(self.binder.source_of_node(host), host)
                        .unwrap_or(host)
                })
            } else {
                self.parent_of(current)
            };
        }
        self.contains_reference(tp, node)
    }

    /// The containsReference walker inside isTypeParameterPossiblyReferenced
    /// (63536-63561).
    fn contains_reference(&mut self, tp: TypeId, node: NodeId) -> CheckResult<bool> {
        match self.kind_of(node) {
            SyntaxKind::ThisType => Ok(matches!(
                self.tables.type_of(tp).data,
                TypeData::TypeParameter {
                    is_this_type: true,
                    ..
                }
            )),
            SyntaxKind::Identifier => {
                let is_this_type = matches!(
                    self.tables.type_of(tp).data,
                    TypeData::TypeParameter {
                        is_this_type: true,
                        ..
                    }
                );
                if is_this_type
                    || !self.is_part_of_type_node(node)
                    || !self.maybe_type_parameter_reference(node)
                {
                    return Ok(false);
                }
                // tsgo (checker.go isTypeParameterPossiblyReferenced):
                // `getSymbolFromTypeReference(node) == tp.symbol`. The name
                // is compared by its symbol, not by its declared type: the
                // check type of a distributive conditional type is the
                // distributed form of the type parameter, a second type
                // of the same symbol, and a comparison of types found no
                // reference to it (isDistributionDependent was false for
                // every distributive conditional type). Resolution is
                // quiet (ignore_errors), like getSymbolAtLocation.
                let resolved = self.resolve_entity_name(
                    node,
                    SymbolFlags::TYPE,
                    /*ignore_errors*/ true,
                    None,
                )?;
                match resolved {
                    Some(candidate)
                        if self
                            .symbol_flags(candidate)
                            .intersects(SymbolFlags::TYPE_PARAMETER) =>
                    {
                        Ok(Some(candidate) == self.tables.type_of(tp).symbol)
                    }
                    _ => Ok(false),
                }
            }
            SyntaxKind::TypeQuery => {
                let Some(data) = self.record_of(node).as_type_query() else {
                    unreachable!("TypeQuery kind implies payload");
                };
                let type_arguments = data.type_arguments;
                let Some(entity_name) = data.expr_name else {
                    return Ok(true);
                };
                let first_identifier = self.first_identifier(entity_name);
                if !self.is_this_identifier(first_identifier) {
                    let first_identifier_symbol = self.get_resolved_symbol(first_identifier)?;
                    let tp_symbol = self.tables.type_of(tp).symbol;
                    let tp_declaration = tp_symbol.and_then(|symbol| {
                        self.binder.symbol(symbol).declarations().first().copied()
                    });
                    let tp_is_this = matches!(
                        self.tables.type_of(tp).data,
                        TypeData::TypeParameter {
                            is_this_type: true,
                            ..
                        }
                    );
                    let tp_scope = match tp_declaration {
                        Some(declaration)
                            if self.kind_of(declaration) == SyntaxKind::TypeParameter =>
                        {
                            self.parent_of(declaration)
                        }
                        Some(declaration) if tp_is_this => Some(declaration),
                        _ => None,
                    };
                    let symbol_declarations = first_identifier_symbol
                        .map(|symbol| self.binder.symbol(symbol).declaration_list());
                    if let (Some(declarations), Some(scope)) = (symbol_declarations, tp_scope) {
                        if !declarations.is_empty() {
                            for declaration in declarations {
                                if self.is_node_descendant_of(declaration, scope) {
                                    return Ok(true);
                                }
                            }
                            for argument in self.nodes_of(type_arguments) {
                                if self.contains_reference(tp, argument)? {
                                    return Ok(true);
                                }
                            }
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            SyntaxKind::MethodDeclaration | SyntaxKind::MethodSignature => {
                let (body, parameters) = match self.data_of(node) {
                    NodeData::MethodDeclaration(data) => (data.body, data.parameters),
                    NodeData::MethodSignature(data) => (None, data.parameters),
                    _ => unreachable!("method kind implies payload"),
                };
                // tsgo reads the reparsed method: a JavaScript method's
                // `@returns` type is its type, its `@template` type
                // parameters are its type parameters and its `@this` tag is
                // its first parameter. A method with a body and a `@returns`
                // type is then not taken to reference every type parameter
                // in scope (its class's `this` type among them), so its type
                // is not instantiated for the `this` argument and its type
                // parameters are not cloned: a call's mapper maps the `T`
                // the written `@returns {X[T]}` resolves to, and the call's
                // hover reuses that node as `X["a"]`.
                let r#type = self.effective_return_type_node(node);
                if r#type.is_none() && body.is_some() {
                    return Ok(true);
                }
                for child in self.type_parameter_declarations_of(node) {
                    if self.contains_reference(tp, child)? {
                        return Ok(true);
                    }
                }
                if let Some(this_type) = self.reparsed_this_type_node(node) {
                    if self.contains_reference(tp, this_type)? {
                        return Ok(true);
                    }
                }
                for child in self.nodes_of(parameters) {
                    if self.contains_reference(tp, child)? {
                        return Ok(true);
                    }
                }
                match r#type {
                    Some(annotation) => self.contains_reference(tp, annotation),
                    None => Ok(false),
                }
            }
            _ => self.for_each_child_of(node, |state, child| state.contains_reference(tp, child)),
        }
    }

    /// tsc-port: instantiateAnonymousType @6.0.3
    /// tsc-hash: bde1b975a7540a89787ebe33ba5a6687d2d56e37688858dd76a35ab126603da9
    /// tsc-span: _tsc.js:63637-63657
    ///
    /// An instantiated expression keeps its originating syntax node.
    fn instantiate_anonymous_type(
        &mut self,
        ty: TypeId,
        mapper: MapperId,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<TypeId> {
        let source = self.tables.type_of(ty);
        debug_assert!(
            source.symbol.is_some(),
            "anonymous type must have symbol to be instantiated"
        );
        let source_symbol = source.symbol;
        let source_alias = if alias_symbol.is_none() {
            self.tables.alias(ty)
        } else {
            None
        };
        let source_object_flags = self.tables.object_flags_of(ty);
        let result = if source_object_flags.intersects(ObjectFlags::MAPPED) {
            let type_parameter = self.get_type_parameter_from_mapped_type(ty)?;
            let fresh_type_parameter = self.clone_type_parameter(type_parameter);
            // 63645: combineTypeMappers(makeUnaryTypeMapper(orig, fresh), mapper)
            // builds a Composite mapper. prependTypeMapping would build a Merged
            // one, equivalent for a unary first mapper but a different kind for
            // compareTypeMappers, which orders Merged mappers by content and
            // leaves Composite ones to the type id.
            let unary = self.make_unary_type_mapper(type_parameter, fresh_type_parameter);
            let fresh_mapper = self.combine_type_mappers(Some(unary), mapper);
            self.retain_inference_mapper(Some(fresh_mapper));
            self.tables
                .set_type_parameter_mapper(fresh_type_parameter, fresh_mapper);
            let mapped = self.mapped_type_data(ty);
            let result = self.tables.create_mapped_type(
                mapped.declaration,
                Some(ty),
                Some(fresh_mapper),
                source_symbol,
            );
            self.links
                .set_fresh_mapped_type_parameter(result, fresh_type_parameter);
            result
        } else {
            // instantiateAnonymousType's target and mapper (63658-63659)
            // are part of the shell from its creation.
            let result = self.tables.create_type(
                TypeFlags::OBJECT,
                TypeData::Object {
                    node_position: 0,
                    instantiated_target: Some(ty),
                    instantiated_mapper: Some(mapper),
                },
            );
            self.retain_inference_mapper(Some(mapper));
            result
        };
        let mut object_flags = (source_object_flags.bits()
            & !(ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED.bits()
                | ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES.bits()))
            | ObjectFlags::INSTANTIATED.bits();
        self.tables.type_mut(result).symbol = source_symbol;
        if source_object_flags.intersects(ObjectFlags::INSTANTIATION_EXPRESSION_TYPE) {
            // 63649-63651: the Instantiated copy keeps the
            // instantiation-expression node — it stays the declaration
            // key for getObjectTypeInstantiation (63464).
            let node = self
                .type_deferred_node(ty)
                .expect("InstantiationExpressionType types stamp their node at creation");
            self.set_fresh_type_deferred_reference_links(result, node, None);
        }
        let new_alias_symbol = alias_symbol.or_else(|| source_alias.and_then(|alias| alias.symbol));
        self.with_instantiated_alias_arguments(
            source_alias.and_then(|alias| alias.type_arguments),
            mapper,
            alias_symbol,
            alias_type_arguments,
            |state, new_alias_type_arguments| {
                if let Some(arguments) = new_alias_type_arguments {
                    object_flags |= state
                        .tables
                        .get_propagating_flags_of_types(arguments, TypeFlags::from_bits(0))
                        .bits();
                }
                let new_alias_type_arguments = state
                    .tables
                    .intern_alias_arguments(new_alias_type_arguments);
                state
                    .tables
                    .set_alias(result, new_alias_symbol, new_alias_type_arguments);
                state.tables.type_mut(result).object_flags = ObjectFlags::from_bits(object_flags);
                Ok(result)
            },
        )
    }

    /// tsc-port: instantiateMappedType @6.0.3
    /// tsc-hash: 3cc26929826853fdea6c1e2e8232afd875339dda2eec65f68f085140cee4f80f
    /// tsc-span: _tsc.js:63573-63600
    fn instantiate_mapped_type(
        &mut self,
        ty: TypeId,
        mapper: MapperId,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<TypeId> {
        if let Some(type_variable) = self.get_homomorphic_type_variable(ty)? {
            let mapped_type_variable = self.instantiate_type(type_variable, Some(mapper))?;
            if type_variable != mapped_type_variable {
                let reduced = self.get_reduced_type(mapped_type_variable)?;
                return self.map_type_with_alias(
                    reduced,
                    &mut |state, constituent| {
                        state.instantiate_mapped_type_constituent(
                            constituent,
                            ty,
                            type_variable,
                            mapper,
                        )
                    },
                    alias_symbol,
                    alias_type_arguments,
                );
            }
        }
        let constraint = self.get_constraint_type_from_mapped_type(ty)?;
        if self.instantiate_type(constraint, Some(mapper))? == self.tables.intrinsics.wildcard {
            return Ok(self.tables.intrinsics.wildcard);
        }
        self.instantiate_anonymous_type(ty, mapper, alias_symbol, alias_type_arguments)
    }

    fn instantiate_mapped_type_constituent(
        &mut self,
        constituent: TypeId,
        mapped_type: TypeId,
        type_variable: TypeId,
        mapper: MapperId,
    ) -> CheckResult<TypeId> {
        let flags = self.tables.flags_of(constituent);
        let eligible = flags.intersects(
            TypeFlags::ANY_OR_UNKNOWN
                | TypeFlags::INSTANTIABLE_NON_PRIMITIVE
                | TypeFlags::OBJECT
                | TypeFlags::INTERSECTION,
        ) && constituent != self.tables.intrinsics.wildcard
            && !self.tables.is_error_type(constituent);
        if !eligible {
            return Ok(constituent);
        }

        if self.get_name_type_from_mapped_type(mapped_type)?.is_none() {
            let is_array = self.is_array_type(constituent)?;
            let any_with_array_constraint = if flags.intersects(TypeFlags::ANY)
                && self
                    .find_resolution_cycle_start_index(
                        ResolutionTarget::Type(type_variable),
                        TypeSystemPropertyName::IMMEDIATE_BASE_CONSTRAINT,
                    )
                    .is_none()
            {
                match self.get_constraint_of_type_parameter(type_variable)? {
                    Some(constraint) => {
                        let mut all_array_or_tuple = true;
                        let mut member_cursor = self.union_members_or_self(constraint);
                        while let Some(member) = member_cursor.next(&self.tables) {
                            if !self.is_array_type(member)? && !self.tables.is_tuple_type(member) {
                                all_array_or_tuple = false;
                                break;
                            }
                        }
                        all_array_or_tuple
                    }
                    None => false,
                }
            } else {
                false
            };
            if is_array || any_with_array_constraint {
                let mapped_mapper =
                    self.prepend_type_mapping(type_variable, constituent, Some(mapper));
                return self.instantiate_mapped_array_type(constituent, mapped_type, mapped_mapper);
            }
            if self.tables.is_tuple_type(constituent) {
                return self.instantiate_mapped_tuple_type(
                    constituent,
                    mapped_type,
                    type_variable,
                    mapper,
                );
            }
            if flags.intersects(TypeFlags::INTERSECTION)
                && self.is_array_or_tuple_or_intersection(constituent)?
            {
                let TypeData::Intersection { types } = self.tables.type_of(constituent).data else {
                    unreachable!("intersection flag implies intersection data");
                };
                return self.with_instantiation_type_list(|state, instantiated| {
                    let mut members = state.tables.cursor(types);
                    instantiated.reserve(members.len());
                    while let Some(member) = members.next(&state.tables) {
                        instantiated.push(state.instantiate_mapped_type_constituent(
                            member,
                            mapped_type,
                            type_variable,
                            mapper,
                        )?);
                    }
                    state.get_intersection_type(instantiated, IntersectionFlags::NONE)
                });
            }
        }

        let mapped_mapper = self.prepend_type_mapping(type_variable, constituent, Some(mapper));
        self.instantiate_anonymous_type(mapped_type, mapped_mapper, None, None)
    }

    fn modified_mapped_readonly_state(state: bool, modifiers: MappedTypeModifiers) -> bool {
        if modifiers.intersects(MappedTypeModifiers::INCLUDE_READONLY) {
            true
        } else if modifiers.intersects(MappedTypeModifiers::EXCLUDE_READONLY) {
            false
        } else {
            state
        }
    }

    fn instantiate_mapped_array_type(
        &mut self,
        array_type: TypeId,
        mapped_type: TypeId,
        mapper: MapperId,
    ) -> CheckResult<TypeId> {
        let number = self.tables.intrinsics.number;
        let element_type =
            self.instantiate_mapped_type_template(mapped_type, number, true, mapper)?;
        if self.tables.is_error_type(element_type) {
            return Ok(self.tables.intrinsics.error);
        }
        let readonly = Self::modified_mapped_readonly_state(
            self.is_readonly_array_type(array_type)?,
            self.get_mapped_type_modifiers(mapped_type),
        );
        self.create_array_type(element_type, readonly)
    }

    fn instantiate_mapped_tuple_type(
        &mut self,
        tuple_type: TypeId,
        mapped_type: TypeId,
        type_variable: TypeId,
        mapper: MapperId,
    ) -> CheckResult<TypeId> {
        let target = self.tables.reference_target(tuple_type);
        let TypeData::TupleTarget(tuple) = self.tables.type_of(target).data else {
            unreachable!("tuple type points at a tuple target");
        };
        let tuple = self.tables.tuple_target(tuple).clone();
        let element_types = self.get_type_argument_list(tuple_type)?;
        let fixed_mapper = if tuple.fixed_length != 0 {
            self.prepend_type_mapping(type_variable, tuple_type, Some(mapper))
        } else {
            mapper
        };
        let mut new_element_types = Vec::with_capacity(self.tables.list(element_types).len());
        for i in 0..self.tables.list(element_types).len() {
            let element_type = self.tables.list(element_types)[i];
            let flags = tuple.element_flags[i];
            let instantiated = if i < tuple.fixed_length {
                let key = self.tables.get_string_literal_type(&i.to_string());
                self.instantiate_mapped_type_template(
                    mapped_type,
                    key,
                    flags.intersects(ElementFlags::OPTIONAL),
                    fixed_mapper,
                )?
            } else if flags.intersects(ElementFlags::VARIADIC) {
                let element_mapper =
                    self.prepend_type_mapping(type_variable, element_type, Some(mapper));
                self.instantiate_type(mapped_type, Some(element_mapper))?
            } else {
                let array = self.create_array_type(element_type, false)?;
                let element_mapper = self.prepend_type_mapping(type_variable, array, Some(mapper));
                let instantiated = self.instantiate_type(mapped_type, Some(element_mapper))?;
                self.get_element_type_of_array_type(instantiated)?
                    .unwrap_or(self.tables.intrinsics.unknown)
            };
            new_element_types.push(instantiated);
        }
        if new_element_types
            .iter()
            .any(|&element| self.tables.is_error_type(element))
        {
            return Ok(self.tables.intrinsics.error);
        }

        let modifiers = self.get_mapped_type_modifiers(mapped_type);
        let new_element_flags: Vec<ElementFlags> = tuple
            .element_flags
            .iter()
            .copied()
            .map(|flags| {
                if modifiers.intersects(MappedTypeModifiers::INCLUDE_OPTIONAL)
                    && flags.intersects(ElementFlags::REQUIRED)
                {
                    ElementFlags::OPTIONAL
                } else if modifiers.intersects(MappedTypeModifiers::EXCLUDE_OPTIONAL)
                    && flags.intersects(ElementFlags::OPTIONAL)
                {
                    ElementFlags::REQUIRED
                } else {
                    flags
                }
            })
            .collect();
        let readonly = Self::modified_mapped_readonly_state(tuple.readonly, modifiers);
        self.create_tuple_type_forced(
            &new_element_types,
            Some(&new_element_flags),
            readonly,
            tuple.labeled_element_declarations.as_deref(),
        )
    }

    fn instantiate_mapped_type_template(
        &mut self,
        ty: TypeId,
        key: TypeId,
        is_optional: bool,
        mapper: MapperId,
    ) -> CheckResult<TypeId> {
        let type_parameter = self.get_type_parameter_from_mapped_type(ty)?;
        let template_mapper = self.append_type_mapping(Some(mapper), type_parameter, key);
        let target = self.mapped_type_data(ty).target.unwrap_or(ty);
        let template = self.get_template_type_from_mapped_type(target)?;
        let property_type = self.instantiate_type(template, Some(template_mapper))?;
        let modifiers = self.get_mapped_type_modifiers(ty);
        let strict_null_checks = self
            .options
            .strict_option_value(self.options.strict_null_checks);
        if strict_null_checks
            && modifiers.intersects(MappedTypeModifiers::INCLUDE_OPTIONAL)
            && !self.maybe_type_of_kind(property_type, TypeFlags::UNDEFINED | TypeFlags::VOID)
        {
            self.get_optional_type(property_type, true)
        } else if strict_null_checks
            && modifiers.intersects(MappedTypeModifiers::EXCLUDE_OPTIONAL)
            && is_optional
        {
            // tsgo removes only the missing type under
            // exactOptionalPropertyTypes, keeping a written `undefined`
            // (instantiateMappedTypeTemplate, checker.go:23073-23074).
            self.remove_missing_or_undefined_type(property_type)
        } else {
            Ok(property_type)
        }
    }

    /// tsc-port: mapTypeWithAlias @6.0.3
    /// tsc-hash: 224ab5c11627768edcffaadb4a0315704e90c285a05b106593ae3aa5e39a78bb
    /// tsc-span: _tsc.js:70052-70054
    pub(crate) fn map_type_with_alias(
        &mut self,
        ty: TypeId,
        mapper: &mut dyn FnMut(&mut Self, TypeId) -> CheckResult<TypeId>,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<TypeId> {
        if self.tables.flags_of(ty).intersects(TypeFlags::UNION) && alias_symbol.is_some() {
            let TypeData::Union { types, .. } = self.tables.type_of(ty).data else {
                unreachable!("union flag implies union data");
            };
            self.with_instantiation_type_list(|state, mapped| {
                let mut members = state.tables.cursor(types);
                mapped.reserve(members.len());
                while let Some(member) = members.next(&state.tables) {
                    mapped.push(mapper(state, member)?);
                }
                state.get_union_type_ex_with_origin(
                    mapped,
                    UnionReduction::Literal,
                    alias_symbol,
                    alias_type_arguments,
                    None,
                )
            })
        } else {
            Ok(self
                .map_type(
                    ty,
                    &mut |state, member| mapper(state, member).map(Some),
                    false,
                )?
                .unwrap_or(self.tables.intrinsics.never))
        }
    }

    /// tsc-port: instantiateType @6.0.3
    /// tsc-hash: deb287805c3917727bbdf4f8437e557278ef62a92382a2ef9a1cf780c501e181
    /// tsc-span: _tsc.js:63675-63684
    pub fn instantiate_type(
        &mut self,
        ty: TypeId,
        mapper: Option<MapperId>,
    ) -> CheckResult<TypeId> {
        match mapper {
            Some(mapper) => self.instantiate_type_with_alias(ty, mapper, None, None, None),
            None => Ok(ty),
        }
    }

    /// tsc-port: instantiateTypeWithAlias @6.0.3
    /// tsc-hash: 7b89d170da7ed964a1fd3c86df71375fa36abc08195649e149cb30d6f255ece9
    /// tsc-span: _tsc.js:63685-63716
    #[inline]
    pub(crate) fn instantiate_type_with_alias(
        &mut self,
        ty: TypeId,
        mapper: MapperId,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
        known_alias_arguments: Option<tsc_types::TypeListId>,
    ) -> CheckResult<TypeId> {
        let alias = InstantiationAlias {
            symbol: alias_symbol,
            arguments: alias_type_arguments,
            known_arguments: known_alias_arguments,
        };
        let alias = (alias_symbol.is_some() || alias_type_arguments.is_some()).then_some(&alias);
        let header = self.tables.type_of(ty);
        if header
            .object_flags
            .intersects(ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED)
        {
            if header
                .object_flags
                .intersects(ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES)
            {
                return self.instantiate_eligible_type(ty, mapper, alias);
            }
        } else if header
            .flags
            .intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE)
        {
            return self.check_instantiation_eligibility(ty, mapper, alias);
        }
        if header.alias.is_none() {
            return Ok(ty);
        }
        self.check_instantiation_eligibility(ty, mapper, alias)
    }

    /// Resolve containment in its usual order when the header alone cannot decide.
    #[inline(never)]
    fn check_instantiation_eligibility(
        &mut self,
        ty: TypeId,
        mapper: MapperId,
        alias: Option<&InstantiationAlias<'_>>,
    ) -> CheckResult<TypeId> {
        // tsgo (checker.go:22494-22500) also instantiates a type whose alias
        // type arguments could contain type variables, so `type Brand<T> =
        // number & {}` gets its new alias type arguments although the type
        // never refers to `T`. tsc 6.0 returned such a type as it was, with
        // the alias's own type parameters as its arguments.
        if !self.could_contain_type_variables(ty)
            && !self.alias_type_arguments_could_contain_type_variables(ty)
        {
            return Ok(ty);
        }
        self.instantiate_eligible_type(ty, mapper, alias)
    }

    #[cold]
    #[inline(never)]
    fn aliased_mapper_key(
        &mut self,
        ty: TypeId,
        alias: &InstantiationAlias<'_>,
    ) -> crate::state::MapperCacheKey {
        let alias_arguments = alias.symbol.and(alias.arguments).map(|arguments| {
            if let Some(id) = alias.known_arguments {
                debug_assert_eq!(self.tables.list(id), arguments);
                id
            } else {
                self.tables.intern_type_list(arguments)
            }
        });
        crate::state::MapperCacheKey {
            ty,
            alias_symbol: alias.symbol,
            alias_arguments,
        }
    }

    /// Enter the counted instantiation only after checking the recursion limits.
    #[inline(never)]
    fn instantiate_eligible_type(
        &mut self,
        ty: TypeId,
        mapper: MapperId,
        alias: Option<&InstantiationAlias<'_>>,
    ) -> CheckResult<TypeId> {
        if self.instantiation_stack.len() == 100 || self.instantiation_count >= 5_000_000 {
            return self.report_instantiation_limit(ty);
        }
        let index = self.find_active_mapper(mapper);
        let key = match alias {
            Some(alias) => self.aliased_mapper_key(ty, alias),
            None => crate::state::MapperCacheKey {
                ty,
                alias_symbol: None,
                alias_arguments: None,
            },
        };
        perf::bump(PerfCounter::MapperCacheLookups);
        // A new scope owns a cleared map. Only recursive visits can find
        // or publish an answer, but both visits intern their alias list above.
        if let Some(depth) = index {
            if let Some(&cached) = self.active_type_mappers_caches[depth].get(&key) {
                perf::bump(PerfCounter::MapperCacheHits);
                return Ok(cached);
            }
        }
        self.total_instantiation_count += 1;
        self.instantiation_count += 1;
        // A simple or array mapper reads its sources and targets directly.
        // No nested check can observe this instantiation's stack entry or a
        // new mapper scope, nor insert an answer between our lookup and
        // publication. A recursive instantiation may have done so.
        if self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::TYPE_PARAMETER)
            && MapperStore::is_direct(mapper)
        {
            perf::bump(PerfCounter::InstantiateTypeWorkerCalls);
            let parameter = self.get_non_distributed_type_parameter(ty);
            self.profile_ops[crate::line_profile::OP_MAPPED] += 1;
            let value = self.map_with_direct_mapper(parameter, self.mappers.get(mapper));
            if let Some(active) = index {
                self.active_type_mappers_caches[active].insert_after_miss(key, value);
            }
            return Ok(value);
        }
        if index.is_none() {
            self.push_active_mapper(mapper);
        }
        self.instantiation_stack.push(ty);
        let result = self.instantiate_type_worker(ty, mapper, alias);
        if index.is_none() {
            self.pop_active_mapper();
        }
        self.instantiation_stack.pop();
        if let (Ok(value), Some(active)) = (&result, index) {
            self.active_type_mappers_caches[active].insert(key, *value);
        }
        result
    }

    #[inline(never)]
    fn report_instantiation_limit(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        self.trace_instant("instantiateType_DepthLimit", || {
            tsc_types::tracing::Args::new()
                .with("typeId", crate::tracing::trace_type_id(ty))
                .with("instantiationDepth", self.instantiation_stack.len())
                .with("instantiationCount", self.instantiation_count)
        });
        // tsgo (checker.go:22502-22518) names the types that recur on
        // the instantiation stack. currentNode is the driver's element
        // cursor (5.4); queries outside the driver (probe entries,
        // relpin) still emit file-less.
        let current_node = self.current_node;
        let names = self.circular_type_names()?;
        match names.as_slice() {
            [] => {
                self.error_at(
                    current_node,
                    &diagnostics::Type_instantiation_is_excessively_deep_and_possibly_infinite,
                    &[],
                );
            }
            [name] => {
                self.error_at_js(
                    current_node,
                    &diagnostics::Instantiations_of_type_0_appear_infinitely_circular,
                    &[name.into()],
                );
            }
            _ => {
                let mut list = tsc_types::JsString::new();
                for (index, name) in names.iter().enumerate() {
                    if index != 0 {
                        list.push_str(", ");
                    }
                    list.push_str("'");
                    list.push_js(name.as_js());
                    list.push_str("'");
                }
                self.error_at_js(
                    current_node,
                    &diagnostics::Instantiations_of_the_following_types_appear_infinitely_circular_0,
                    &[(&list).into()],
                );
            }
        }
        Ok(self.tables.intrinsics.error)
    }

    fn alias_type_arguments_could_contain_type_variables(&mut self, ty: TypeId) -> bool {
        if self.tables.alias_symbol(ty).is_none() {
            return false;
        }
        let Some(arguments) = self.tables.alias_type_argument_list(ty) else {
            return false;
        };
        self.list_could_contain_type_variables(arguments)
    }

    /// tsgo: getCircularTypeNames (checker.go:22546-22564). The types that
    /// occur a third time on the instantiation stack, by their alias's or
    /// own symbol, in stack order; internal symbol names are skipped.
    fn circular_type_names(&mut self) -> CheckResult<Vec<tsc_types::JsString>> {
        let mut counts = rustc_hash::FxHashMap::<TypeId, u32>::default();
        let mut symbols = Vec::new();
        for &ty in &self.instantiation_stack {
            let count = counts.entry(ty).or_insert(0);
            *count += 1;
            if *count == 3 {
                if let Some(symbol) = self
                    .tables
                    .alias_symbol(ty)
                    .or(self.tables.type_of(ty).symbol)
                {
                    symbols.push(symbol);
                }
            }
        }
        // Printing runs below the limit: the stack is set aside meanwhile.
        let stack = std::mem::take(&mut self.instantiation_stack);
        let mut names: Vec<tsc_types::JsString> = Vec::new();
        let mut result = Ok(());
        for symbol in symbols {
            // tsgo's internal names start with "\xFE"; tsc-rs spells them
            // with "__", user names with a leading "__" escape to "___".
            let escaped = self.binder.symbol(symbol).escaped_name;
            let text = escaped.as_js();
            if text.is_empty() || (text.starts_with("__") && !text.starts_with("___")) {
                continue;
            }
            match self.emit_symbol_to_string_default(symbol) {
                Ok(name) => {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        self.instantiation_stack = stack;
        result.map(|()| names)
    }

    /// tsc-port: instantiateTypeWorker @6.0.3
    /// tsc-hash: b13e58cd032228486ee4b1aaf036cfd363ea106831c16d6bc6c3e4f2d537b0e9
    /// tsc-span: _tsc.js:63717-63795
    ///
    /// Index/IndexedAccess/ReverseMapped/Conditional/Substitution are live.
    #[inline(always)]
    fn instantiate_type_worker(
        &mut self,
        ty: TypeId,
        mapper: MapperId,
        alias: Option<&InstantiationAlias<'_>>,
    ) -> CheckResult<TypeId> {
        perf::bump(PerfCounter::InstantiateTypeWorkerCalls);
        let source = self.tables.type_of(ty);
        let flags = source.flags;
        if flags.intersects(TypeFlags::TYPE_PARAMETER) {
            return self.get_mapped_type(ty, mapper);
        }
        let (alias_symbol, alias_type_arguments) = match alias {
            Some(alias) => (alias.symbol, alias.arguments),
            None => (None, None),
        };
        if flags.intersects(TypeFlags::OBJECT) {
            let object_flags = source.object_flags;
            if object_flags
                .intersects(ObjectFlags::REFERENCE | ObjectFlags::ANONYMOUS | ObjectFlags::MAPPED)
            {
                let node = if object_flags.intersects(ObjectFlags::REFERENCE) {
                    let (position, target, arguments) = match source.data {
                        TypeData::Reference {
                            node_position,
                            target,
                            resolved_type_arguments,
                        } => (node_position, target, resolved_type_arguments),
                        // Tuple and generic targets refer to themselves and use
                        // their parameter list as their resolved arguments.
                        _ => (
                            source.deferred_node_position(),
                            ty,
                            self.tables.try_type_argument_list(ty),
                        ),
                    };
                    let node = NodeId::from_position(position);
                    if node.is_none() {
                        let resolved =
                            arguments.expect("eager references have resolved type arguments");
                        return self.with_changed_instantiation_list(
                            resolved,
                            mapper,
                            |state, arguments| match arguments {
                                Some(arguments) => {
                                    state.create_normalized_type_reference_forced(target, arguments)
                                }
                                None => Ok(ty),
                            },
                        );
                    }
                    node
                } else if object_flags.intersects(ObjectFlags::INSTANTIATION_EXPRESSION_TYPE) {
                    NodeId::from_position(source.deferred_node_position())
                } else {
                    None
                };
                if object_flags.intersects(ObjectFlags::REVERSE_MAPPED) {
                    return self.instantiate_reverse_mapped_type(ty, mapper);
                }
                return self.get_object_type_instantiation(
                    ty,
                    object_flags,
                    node,
                    mapper,
                    alias_symbol,
                    alias_type_arguments,
                );
            }
            return Ok(ty);
        }
        if flags.intersects(TypeFlags::UNION_OR_INTERSECTION) {
            let origin = match &self.tables.type_of(ty).data {
                TypeData::Union { origin, .. } if flags.intersects(TypeFlags::UNION) => *origin,
                _ => None,
            };
            let source_types = match origin {
                Some(origin)
                    if self
                        .tables
                        .flags_of(origin)
                        .intersects(TypeFlags::UNION_OR_INTERSECTION) =>
                {
                    match &self.tables.type_of(origin).data {
                        TypeData::Union { types, .. } => *types,
                        TypeData::Intersection { types } => *types,
                        _ => unreachable!("origin union/intersection flag implies member data"),
                    }
                }
                _ => match &self.tables.type_of(ty).data {
                    TypeData::Union { types, .. } => *types,
                    TypeData::Intersection { types } => *types,
                    _ => unreachable!("union/intersection flag implies member data"),
                },
            };
            return self.with_changed_instantiation_list(
                source_types,
                mapper,
                |state, new_types| {
                    if new_types.is_none() && alias_symbol == state.tables.alias_symbol(ty) {
                        return Ok(ty);
                    }
                    let new_alias_symbol = alias_symbol.or(state.tables.alias_symbol(ty));
                    state.with_instantiated_alias_arguments(
                        state.tables.alias_type_argument_list(ty),
                        mapper,
                        alias_symbol,
                        alias_type_arguments,
                        |state, new_alias_type_arguments| {
                            // An alias change alone still rebuilds the type. Give the mutable
                            // constructor an owned view of the original members in that case.
                            let original;
                            let new_types = match new_types {
                                Some(changed) => changed,
                                None => {
                                    original = state.tables.list_copy(source_types);
                                    &original
                                }
                            };
                            let origin_is_intersection = origin.is_some_and(|origin| {
                                state
                                    .tables
                                    .flags_of(origin)
                                    .intersects(TypeFlags::INTERSECTION)
                            });
                            if flags.intersects(TypeFlags::INTERSECTION) || origin_is_intersection {
                                state.get_intersection_type_ex(
                                    new_types,
                                    IntersectionFlags::NONE,
                                    new_alias_symbol,
                                    new_alias_type_arguments,
                                )
                            } else {
                                state.get_union_type_ex_with_origin(
                                    new_types,
                                    UnionReduction::Literal,
                                    new_alias_symbol,
                                    new_alias_type_arguments,
                                    None,
                                )
                            }
                        },
                    )
                },
            );
        }
        if flags.intersects(TypeFlags::INDEX) {
            // 63749: the StringsOnly bit deliberately drops on
            // instantiation (getIndexType default flags).
            let TypeData::Index { ty: inner, .. } = self.tables.type_of(ty).data else {
                unreachable!("index flag implies index data");
            };
            let new_inner = self.instantiate_type(inner, Some(mapper))?;
            return self.get_index_type(new_inner, tsc_types::IndexFlags::NONE);
        }
        if flags.intersects(TypeFlags::TEMPLATE_LITERAL) {
            let TypeData::TemplateLiteral(template) = self.tables.type_of(ty).data else {
                unreachable!("template flag implies template data");
            };
            let types = self.tables.template_literal(template).types;
            return self.with_instantiation_text_list(|state, texts| {
                texts.extend_from_slice(&state.tables.template_literal(template).texts);
                state.with_instantiation_type_list(|state, new_types| {
                    state.instantiate_type_list_into(types, mapper, new_types)?;
                    state.get_template_literal_type_from_texts(texts, new_types)
                })
            });
        }
        if flags.intersects(TypeFlags::STRING_MAPPING) {
            let TypeData::StringMapping { ty: inner } = self.tables.type_of(ty).data else {
                unreachable!("string-mapping flag implies string-mapping data");
            };
            let symbol = self
                .tables
                .type_of(ty)
                .symbol
                .expect("string-mapping types carry the intrinsic symbol");
            let new_inner = self.instantiate_type(inner, Some(mapper))?;
            return self.get_string_mapping_type(symbol, new_inner);
        }
        if flags.intersects(TypeFlags::INDEXED_ACCESS) {
            let new_alias_symbol = alias_symbol.or(self.tables.alias_symbol(ty));
            return self.with_instantiated_alias_arguments(
                self.tables.alias_type_argument_list(ty),
                mapper,
                alias_symbol,
                alias_type_arguments,
                |state, new_alias_type_arguments| {
                    let TypeData::IndexedAccess {
                        object_type,
                        index_type,
                        access_flags,
                    } = state.tables.type_of(ty).data
                    else {
                        unreachable!("indexed-access flag implies indexed-access data");
                    };
                    let new_object = state.instantiate_type(object_type, Some(mapper))?;
                    let new_index = state.instantiate_type(index_type, Some(mapper))?;
                    state.get_indexed_access_type(
                        new_object,
                        new_index,
                        access_flags,
                        /*access_node*/ None,
                        new_alias_symbol,
                        new_alias_type_arguments,
                    )
                },
            );
        }
        if flags.intersects(TypeFlags::CONDITIONAL) {
            let TypeData::Conditional(data) = self.tables.type_of(ty).data else {
                unreachable!("Conditional flag implies conditional data");
            };
            let data = *self.tables.conditional_data(data);
            return self.get_conditional_type_instantiation(
                ty,
                data.mapper,
                mapper,
                /*for_constraint*/ false,
                alias_symbol,
                alias_type_arguments,
            );
        }
        if flags.intersects(TypeFlags::SUBSTITUTION) {
            let TypeData::Substitution(data) = self.tables.type_of(ty).data else {
                unreachable!("Substitution flag implies substitution data");
            };
            let new_base = self.instantiate_type(data.base_type, Some(mapper))?;
            if self.tables.is_no_infer_type(ty) {
                return self.get_no_infer_type(new_base);
            }
            let new_constraint = self.instantiate_type(data.constraint, Some(mapper))?;
            if self
                .tables
                .flags_of(new_base)
                .intersects(TypeFlags::TYPE_VARIABLE)
                && self.is_generic_type(new_constraint)?
            {
                return Ok(self.tables.get_substitution_type(new_base, new_constraint));
            }
            let restrictive_base = self.get_restrictive_instantiation(new_base)?;
            let restrictive_constraint = self.get_restrictive_instantiation(new_constraint)?;
            if self
                .tables
                .flags_of(new_constraint)
                .intersects(TypeFlags::ANY_OR_UNKNOWN)
                || self.is_type_assignable_to(restrictive_base, restrictive_constraint)?
            {
                return Ok(new_base);
            }
            return if self
                .tables
                .flags_of(new_base)
                .intersects(TypeFlags::TYPE_VARIABLE)
            {
                Ok(self.tables.get_substitution_type(new_base, new_constraint))
            } else {
                self.get_intersection_type(&[new_constraint, new_base], IntersectionFlags::NONE)
            };
        }
        Ok(ty)
    }

    /// tsc-port: instantiateReverseMappedType @6.0.3
    /// tsc-hash: a975319230a41417bfa17d5cfaae9069212e9a107a4973421bdcf25e52ebd86a
    /// tsc-span: _tsc.js:63796-63814
    fn instantiate_reverse_mapped_type(
        &mut self,
        ty: TypeId,
        mapper: MapperId,
    ) -> CheckResult<TypeId> {
        let TypeData::ReverseMapped(reverse) = self.tables.type_of(ty).data else {
            unreachable!("reverse mapped flags imply reverse payload");
        };
        let inner_mapped_type = self.instantiate_type(reverse.mapped_type, Some(mapper))?;
        if !self
            .tables
            .object_flags_of(inner_mapped_type)
            .intersects(ObjectFlags::MAPPED)
        {
            return Ok(ty);
        }
        let inner_index_type = self.instantiate_type(reverse.constraint_type, Some(mapper))?;
        if !self
            .tables
            .flags_of(inner_index_type)
            .intersects(TypeFlags::INDEX)
        {
            return Ok(ty);
        }
        let source = self.instantiate_type(reverse.source, Some(mapper))?;
        Ok(self
            .infer_type_for_homomorphic_mapped_type(source, inner_mapped_type, inner_index_type)?
            .unwrap_or(ty))
    }

    /// instantiateList + instantiateTypes (63298-63317): tsc returns
    /// the same array when nothing changed — callers compare slices for
    /// the same identity answer.
    /// tsc-port: instantiateTypes @6.0.3
    /// tsc-hash: 17f124dd9f7f604b58aafe5fe9c84a8d4cd7c95016a760fb344f3c8d357e66b6
    /// tsc-span: _tsc.js:63315-63317
    pub fn instantiate_types(
        &mut self,
        types: &[TypeId],
        mapper: MapperId,
    ) -> CheckResult<Vec<TypeId>> {
        let mut result = Vec::with_capacity(types.len());
        for &ty in types {
            result.push(self.instantiate_type(ty, Some(mapper))?);
        }
        Ok(result)
    }

    /// tsc-port: instantiateIndexInfo @6.0.3
    /// tsc-hash: 3b4b664a5bbf383ab52e2a181219942ffc8a604bf3484fb8fba14a5cff5e8a99
    /// tsc-span: _tsc.js:63829-63831
    ///
    /// `components` is not modeled (index-signature declaration lists,
    /// 5.3).
    pub fn instantiate_index_info(
        &mut self,
        info: &crate::state::IndexInfo,
        mapper: MapperId,
    ) -> CheckResult<crate::state::IndexInfo> {
        let value_type = self.instantiate_type(info.value_type, Some(mapper))?;
        Ok(crate::state::IndexInfo {
            key_type: info.key_type,
            value_type,
            is_readonly: info.is_readonly,
            declaration: info.declaration,
            components: None,
            is_enum_number_index_info: false,
            is_any_base_type_index_info: false,
        })
    }

    /// tsc-port: getPermissiveInstantiation @6.0.3
    /// tsc-hash: b215e803aced2e65175ffa5a5f69c5bc14075e5898b9e01e29edf4d45182474b
    /// tsc-span: _tsc.js:63815-63817
    pub fn get_permissive_instantiation(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::PRIMITIVE | TypeFlags::ANY_OR_UNKNOWN | TypeFlags::NEVER)
        {
            return Ok(ty);
        }
        if let Some(cached) = self.links.type_cold().permissive_instantiation.resolved(ty) {
            return Ok(cached);
        }
        let mapper = self.permissive_mapper;
        let result = self.instantiate_type(ty, Some(mapper))?;
        self.links
            .set_type_permissive_instantiation(self.speculation_depth, ty, result);
        Ok(result)
    }

    /// tsc-port: getRestrictiveInstantiation @6.0.3
    /// tsc-hash: d450bbffe7bd10c6ad0d93eb8bacb16be8a7b92303aee9a7565e3ff43c328716
    /// tsc-span: _tsc.js:63818-63828
    pub fn get_restrictive_instantiation(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::PRIMITIVE | TypeFlags::ANY_OR_UNKNOWN | TypeFlags::NEVER)
        {
            return Ok(ty);
        }
        if let Some(cached) = self
            .links
            .type_cold()
            .restrictive_instantiation
            .resolved(ty)
        {
            return Ok(cached);
        }
        let mapper = self.restrictive_mapper;
        let result = self.instantiate_type(ty, Some(mapper))?;
        self.links
            .set_type_restrictive_instantiation(self.speculation_depth, ty, result);
        self.links
            .set_type_restrictive_instantiation(self.speculation_depth, result, result);
        Ok(result)
    }

    // ---- the active-mapper instantiation cache stack ----

    /// tsc-port: pushActiveMapper @6.0.3
    /// tsc-hash: 2427ee73f242d95460bbfce1cdf64a5dc8ca97c820c33f7dad5bcb5f7b96b500
    /// tsc-span: _tsc.js:73606-73610
    pub(crate) fn push_active_mapper(&mut self, mapper: MapperId) {
        perf::bump(PerfCounter::MapperScopePushes);
        let depth = self.active_type_mappers.len();
        if depth == self.active_type_mappers_caches.len() {
            self.grow_active_mapper_caches();
        }
        self.active_type_mappers.push(mapper);
    }

    /// Only when reaching a new maximum depth. Keep the temporary, which
    /// includes the inline entry arrays, off the instantiation stack.
    #[cold]
    #[inline(never)]
    fn grow_active_mapper_caches(&mut self) {
        self.active_type_mappers_caches.push(Default::default());
    }

    /// tsc-port: popActiveMapper @6.0.3
    /// tsc-hash: 13a2f9c435dc40c4e65324e250a5929c9bc93e9c3505415df1bac1904a774b07
    /// tsc-span: _tsc.js:73611-73615
    pub(crate) fn pop_active_mapper(&mut self) {
        self.active_type_mappers.pop().expect("active mapper scope");
        self.active_type_mappers_caches[self.active_type_mappers.len()].clear_on_pop();
    }

    /// tsc-port: findActiveMapper @6.0.3
    /// tsc-hash: ebb0d31c2e466f9a5a5171f23e8516ff8ac51e11ab41c262d6f5017d57d94485
    /// tsc-span: _tsc.js:73616-73623
    fn find_active_mapper(&self, mapper: MapperId) -> Option<usize> {
        self.active_type_mappers
            .iter()
            .rposition(|&active| active == mapper)
    }

    /// tsc-port: clearActiveMapperCaches @6.0.3
    /// tsc-hash: 539854d51a7890365bc0b09ce9824c96bd99c58af56d39259310500e282d6a60
    /// tsc-span: _tsc.js:73624-73628
    ///
    /// getInferredType's exit invalidation (69310): a freshly resolved
    /// inference changes what the non-fixing/fixing mappers produce,
    /// so every in-flight active-mapper instantiation cache on the
    /// stack is dropped — stale entries there are a silent-wrong-type
    /// source, not a crash.
    pub(crate) fn clear_active_mapper_caches(&mut self) {
        for cache in &mut self.active_type_mappers_caches[..self.active_type_mappers.len()] {
            cache.clear();
        }
    }

    // ---- couldContainTypeVariables ----

    /// tsc-port: couldContainTypeVariables @6.0.3
    /// tsc-hash: 69d9595fd8e7e94d39069abfae52d4c64f24df7bcc018db02a0ed42f60cf744d
    /// tsc-span: _tsc.js:68331-68343
    ///
    /// A computed answer returns inline; the worker computes it once.
    #[inline]
    pub fn could_contain_type_variables(&mut self, ty: TypeId) -> bool {
        let object_flags = self.tables.object_flags_of(ty);
        if object_flags.intersects(ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED) {
            return object_flags.intersects(ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES);
        }
        if !self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE)
        {
            return false;
        }
        self.could_contain_type_variables_worker(ty)
    }

    #[inline(never)]
    fn could_contain_type_variables_worker(&mut self, ty: TypeId) -> bool {
        let flags = self.tables.flags_of(ty);
        // Keep the Go worker's gate as well as the entry's inline gate:
        // only structured/instantiable types acquire the computed bits.
        if !flags.intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE) {
            return false;
        }
        let object_flags = self.tables.object_flags_of(ty);
        let result = flags.intersects(TypeFlags::INSTANTIABLE)
            || (flags.intersects(TypeFlags::OBJECT)
                && !self.is_non_generic_top_level_type(ty)
                && ((object_flags.intersects(ObjectFlags::REFERENCE) && {
                    // `type.node || some(getTypeArguments(type), ...)`
                    // (68336): node-carrying references short-circuit
                    // true without forcing their arguments.
                    self.type_deferred_node(ty).is_some() || {
                        let arguments = self
                            .tables
                            .try_type_argument_list(ty)
                            .expect("eager references have resolved type arguments");
                        self.list_could_contain_type_variables(arguments)
                    }
                }) || (object_flags.intersects(ObjectFlags::ANONYMOUS)
                    && self.tables.type_of(ty).symbol.is_some_and(|symbol| {
                        self.binder.symbol(symbol).flags.intersects(
                            SymbolFlags::FUNCTION
                                | SymbolFlags::METHOD
                                | SymbolFlags::CLASS
                                | SymbolFlags::TYPE_LITERAL
                                | SymbolFlags::OBJECT_LITERAL,
                        ) && !self.binder.symbol(symbol).declarations().is_empty()
                    }))
                    || object_flags.intersects(
                        ObjectFlags::MAPPED
                            | ObjectFlags::REVERSE_MAPPED
                            | ObjectFlags::OBJECT_REST_TYPE
                            | ObjectFlags::INSTANTIATION_EXPRESSION_TYPE,
                    )))
            || (flags.intersects(TypeFlags::UNION_OR_INTERSECTION)
                && !flags.intersects(TypeFlags::ENUM_LITERAL)
                && !self.is_non_generic_top_level_type(ty)
                && {
                    let types = match self.tables.type_of(ty).data {
                        TypeData::Union { types, .. } | TypeData::Intersection { types } => types,
                        _ => unreachable!("union/intersection flag implies member data"),
                    };
                    self.list_could_contain_type_variables(types)
                });
        // Go checker.go:22690 caches every eligible type, including type
        // parameters, indexed accesses and conditional/template types.
        // ObjectFlagsType excludes those instantiable types.
        let updated = self.tables.object_flags_of(ty).bits()
            | ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES_COMPUTED.bits()
            | if result {
                ObjectFlags::COULD_CONTAIN_TYPE_VARIABLES.bits()
            } else {
                0
            };
        self.tables.type_mut(ty).object_flags = ObjectFlags::from_bits(updated);
        result
    }

    /// Re-read the backing store after each recursive call, stopping at the first match.
    fn list_could_contain_type_variables(&mut self, list: tsc_types::TypeListId) -> bool {
        let mut cursor = self.tables.cursor(list);
        while let Some(ty) = cursor.next(&self.tables) {
            if self.could_contain_type_variables(ty) {
                return true;
            }
        }
        false
    }

    /// tsc-port: isNonGenericTopLevelType @6.0.3
    /// tsc-hash: 9a8529c79d22d005a3e0866a1e80befc1fdd042ea2a2bab0d5dd5659f758d565
    /// tsc-span: _tsc.js:68344-68350
    ///
    /// tsgo (checker.go isNonGenericTopLevelType) tests
    /// `len(t.alias.typeArguments) == 0`: an empty list counts as none. An
    /// imported all-defaults alias written without arguments keeps an empty
    /// list (getTypeArgumentsFromNode), and stays non-generic.
    fn is_non_generic_top_level_type(&self, ty: TypeId) -> bool {
        if let (Some(alias_symbol), true) = (
            self.tables.alias_symbol(ty),
            self.tables
                .alias_type_arguments(ty)
                .is_none_or(<[TypeId]>::is_empty),
        ) {
            // tsgo: a type alias declaration, else the reparsed
            // `@typedef` / `@callback` (its JSTypeAliasDeclaration).
            let declarations = self.binder.symbol(alias_symbol).declarations();
            let declaration = declarations
                .iter()
                .copied()
                .find(|&declaration| self.kind_of(declaration) == SyntaxKind::TypeAliasDeclaration)
                .or_else(|| {
                    declarations
                        .iter()
                        .copied()
                        .find(|&declaration| self.is_jsdoc_type_alias(declaration))
                });
            // findAncestor(declaration.parent, SourceFile → true,
            // ModuleDeclaration → false, else "quit"): only a DIRECT
            // source-file parent answers true. tsgo's reparser hoists a
            // comment's typedef beside the statement the comment belongs
            // to, so a tag's parent is that statement's parent.
            return declaration.is_some_and(|declaration| {
                let parent = if self.is_jsdoc_type_alias(declaration) {
                    self.parent_of(declaration)
                        .and_then(|document| self.parent_of(document))
                        .and_then(|host| self.parent_of(host))
                } else {
                    self.parent_of(declaration)
                };
                parent.is_some_and(|parent| self.kind_of(parent) == SyntaxKind::SourceFile)
            });
        }
        false
    }

    // ---- outer type parameters ----

    /// tsc-port: appendTypeParameters @6.0.3
    /// tsc-hash: d3bbd01ed1f4fccff64ff602130783b4b417f479b4f8fde6fe37604eb6c092f6
    /// tsc-span: _tsc.js:57008-57013
    pub(crate) fn append_type_parameters(
        &mut self,
        mut type_parameters: Vec<TypeId>,
        declarations: &[NodeId],
    ) -> Vec<TypeId> {
        for &declaration in declarations {
            let Some(symbol) = self.node_symbol(declaration) else {
                continue;
            };
            // getSymbolOfDeclaration (49936) chases getMergedSymbol:
            // same-named type parameters of MERGED interface
            // declarations (lib Promise across es2015.promise +
            // symbol.wellknown) are one merged symbol — without the
            // chase each declaration minted its own parameter type and
            // `Promise<T, T>` mis-reported arity 2 (lib-loading L2
            // find; getLateBoundSymbol stays elided with late binding).
            let symbol = self.get_merged_symbol(symbol);
            let declared = self.get_declared_type_of_type_parameter(symbol);
            if !type_parameters.contains(&declared) {
                type_parameters.push(declared);
            }
        }
        type_parameters
    }

    /// tsgo-port: getTypeParametersFromDeclaration @7.1 (checker.go:20249-20258):
    /// a JavaScript function typed by a `@type` signature has that
    /// signature's type parameters.
    pub(crate) fn get_type_parameters_from_declaration(
        &mut self,
        declaration: NodeId,
    ) -> CheckResult<Vec<TypeId>> {
        if let Some(signature) = self.get_signature_of_type_tag(declaration)? {
            return Ok(self
                .signature_of(signature)
                .cloned_type_parameters()
                .unwrap_or_default()
                .into_vec());
        }
        let declarations = self.type_parameter_declarations_of(declaration);
        Ok(self.append_type_parameters(Vec::with_capacity(declarations.len()), &declarations))
    }

    /// tsrs-native: typed NodeData projection for tsc's direct
    /// `node.typeParameters` reads; the Rust arena has no shared
    /// structural field accessor.
    ///
    /// Effective JSDoc declarations can combine multiple template-tag
    /// arrays and therefore use `type_parameter_declarations_of`.
    pub(crate) fn type_parameter_declaration_list_of(
        &self,
        node: NodeId,
    ) -> Option<tsc_syntax::NodeArrayId> {
        match_record! { self.record_of(node), {
            as_class_declaration(data) => data.type_parameters,
            as_class_expression(data) => data.type_parameters,
            as_interface_declaration(data) => data.type_parameters,
            as_type_alias_declaration(data) => data.type_parameters,
            as_function_declaration(data) => data.type_parameters,
            as_method_declaration(data) => data.type_parameters,
            as_method_signature(data) => data.type_parameters,
            as_call_signature(data) => data.type_parameters,
            as_construct_signature(data) => data.type_parameters,
            as_function_type(data) => data.type_parameters,
            as_constructor_type(data) => data.type_parameters,
            as_function_expression(data) => data.type_parameters,
            as_arrow_function(data) => data.type_parameters,
            as_constructor(data) => data.type_parameters,
            as_get_accessor(data) => data.type_parameters,
            as_set_accessor(data) => data.type_parameters,
            as_js_doc_function_type(data) => data.type_parameters,
            as_js_doc_template_tag(data) => data.type_parameters,
            _ => None,
        }}
    }

    /// tsc-port: getEffectiveTypeParameterDeclarations @6.0.3
    /// tsc-hash: 04140ebbefd68b55eef3fc021cd5423faef96e0cbd640a51ab3e612b49a56544
    /// tsc-span: _tsc.js:11782-11813
    pub(crate) fn type_parameter_declarations_of(&self, node: NodeId) -> Vec<NodeId> {
        if self.kind_of(node) == SyntaxKind::JSDocSignature {
            if self
                .parent_of(node)
                .is_some_and(|parent| self.kind_of(parent) == SyntaxKind::JSDocOverloadTag)
            {
                if let Some(document) = self.get_jsdoc_root(node) {
                    if let Some(data) = self.record_of(document).as_js_doc() {
                        return self
                            .nodes_of(data.tags)
                            .into_iter()
                            .filter_map(|tag| match self.data_of(tag) {
                                NodeData::JSDocTemplateTag(data) => {
                                    Some(self.nodes_of(data.type_parameters))
                                }
                                _ => None,
                            })
                            .flatten()
                            .collect();
                    }
                }
            }
            return Vec::new();
        }
        if self.is_jsdoc_type_alias(node) {
            if let Some(document) = self.parent_of(node) {
                if let Some(data) = self.record_of(document).as_js_doc() {
                    return self
                        .nodes_of(data.tags)
                        .into_iter()
                        .filter_map(|tag| match self.data_of(tag) {
                            NodeData::JSDocTemplateTag(data) => {
                                Some(self.nodes_of(data.type_parameters))
                            }
                            _ => None,
                        })
                        .flatten()
                        .collect();
                }
            }
            return Vec::new();
        }
        let syntactic = self.nodes_of(self.type_parameter_declaration_list_of(node));
        if !syntactic.is_empty() {
            return syntactic.to_vec();
        }
        // tsgo node.TypeParameters(): a JavaScript function or class has the
        // type parameters its reparser hosts from the comment's `@template`
        // tags (a `@type` signature's own stay in that signature).
        if self.is_in_js_file(node) {
            return self.reparsed_type_parameters(node);
        }
        Vec::new()
    }

    /// tsc-port: getOuterTypeParameters @6.0.3
    /// tsc-hash: c803db747a9b456f3fdf5ab1b1374d0b5426c33155735e4150eeeee52e3a6128
    /// tsc-span: _tsc.js:57014-57079
    pub(crate) fn get_outer_type_parameters(
        &mut self,
        node: NodeId,
        include_this_types: bool,
    ) -> CheckResult<Option<Vec<TypeId>>> {
        let mut node = node;
        loop {
            let Some(next) = self.parent_of(node) else {
                return Ok(None);
            };
            node = next;
            // tsgo getOuterTypeParameters (TypeScript 7.1) has no JavaScript
            // prototype-assignment arm.
            let kind = self.kind_of(node);
            match kind {
                SyntaxKind::ClassDeclaration
                | SyntaxKind::ClassExpression
                | SyntaxKind::InterfaceDeclaration
                | SyntaxKind::CallSignature
                | SyntaxKind::ConstructSignature
                | SyntaxKind::MethodSignature
                | SyntaxKind::FunctionType
                | SyntaxKind::ConstructorType
                | SyntaxKind::JSDocFunctionType
                | SyntaxKind::FunctionDeclaration
                | SyntaxKind::MethodDeclaration
                | SyntaxKind::FunctionExpression
                | SyntaxKind::ArrowFunction
                | SyntaxKind::TypeAliasDeclaration
                | SyntaxKind::JSDocTemplateTag
                | SyntaxKind::JSDocTypedefTag
                | SyntaxKind::JSDocCallbackTag
                | SyntaxKind::MappedType
                | SyntaxKind::ConditionalType => {
                    let outer = self
                        .get_outer_type_parameters(node, include_this_types)?
                        .unwrap_or_default();
                    if (matches!(
                        kind,
                        SyntaxKind::FunctionExpression | SyntaxKind::ArrowFunction
                    ) || self.is_object_literal_method(node))
                        && self.is_context_sensitive(node)
                    {
                        // 57052-57057: context-sensitive function
                        // expressions replay their CHECKED signature's
                        // type parameters (the contextual assignment
                        // may have instantiated them); others fall
                        // through to the declared-type-parameter
                        // append.
                        let symbol = self.get_symbol_of_declaration(node)?;
                        let ty = self.get_type_of_symbol(symbol)?;
                        let signatures = self
                            .get_signatures_of_type(ty, crate::structural::SignatureKind::Call)?;
                        if let Some(&first) = signatures.first() {
                            if let Some(type_parameters) =
                                self.signature_of(first).cloned_type_parameters()
                            {
                                let mut result = outer;
                                result.extend(type_parameters.iter().copied());
                                return Ok(Some(result));
                            }
                        }
                    }
                    if kind == SyntaxKind::MappedType {
                        let Some(data) = self.record_of(node).as_mapped_type() else {
                            unreachable!("MappedType kind implies payload");
                        };
                        let type_parameter = data
                            .type_parameter
                            .expect("parser invariant: MappedType type_parameter always parsed");
                        let symbol = self
                            .node_symbol(type_parameter)
                            .expect("binder invariant: type parameters are always bound");
                        // getSymbolOfDeclaration (57051).
                        let symbol = self.get_merged_symbol(symbol);
                        let declared = self.get_declared_type_of_type_parameter(symbol);
                        let mut result = outer;
                        result.push(declared);
                        return Ok(Some(result));
                    }
                    if kind == SyntaxKind::ConditionalType {
                        let infer_parameters = self.get_infer_type_parameters(node);
                        let mut result = outer;
                        result.extend(infer_parameters);
                        return Ok(Some(result));
                    }
                    let declarations = self.type_parameter_declarations_of(node);
                    let mut outer_and_own = self.append_type_parameters(outer, &declarations);
                    if include_this_types
                        && (matches!(
                            kind,
                            SyntaxKind::ClassDeclaration
                                | SyntaxKind::ClassExpression
                                | SyntaxKind::InterfaceDeclaration
                        ) || self.is_js_constructor(node))
                    {
                        // 57063-57066: append the declared type's
                        // thisType (GenericType shapes only — plain
                        // thisless interfaces carry none).
                        let symbol = self.node_symbol(node).expect(
                            "binder invariant: class/interface declarations are always bound",
                        );
                        // getSymbolOfDeclaration (57065): the MERGED
                        // symbol owns the one true declared type.
                        let symbol = self.get_merged_symbol(symbol);
                        let declared = self.get_declared_type_of_class_or_interface(symbol)?;
                        if let TypeData::GenericType { this_type, .. } =
                            self.tables.type_of(declared).data
                        {
                            outer_and_own.push(this_type);
                        }
                    }
                    return Ok(Some(outer_and_own));
                }
                SyntaxKind::JSDocParameterTag => {
                    if let Some(symbol) = self.parameter_symbol_from_jsdoc(node) {
                        if let Some(value_declaration) =
                            self.binder.symbol(symbol).value_declaration
                        {
                            node = value_declaration;
                        }
                    }
                }
                SyntaxKind::JSDoc => {
                    let mut outer = self
                        .get_outer_type_parameters(node, include_this_types)?
                        .unwrap_or_default();
                    if let Some(data) = self.record_of(node).as_js_doc() {
                        let declarations: Vec<NodeId> = self
                            .nodes_of(data.tags)
                            .into_iter()
                            .filter_map(|tag| match self.data_of(tag) {
                                NodeData::JSDocTemplateTag(data) => {
                                    Some(self.nodes_of(data.type_parameters))
                                }
                                _ => None,
                            })
                            .flatten()
                            .collect();
                        outer = self.append_type_parameters(outer, &declarations);
                    }
                    return Ok(Some(outer));
                }
                _ => {}
            }
        }
    }

    /// tsc-port: getInferTypeParameters @6.0.3
    /// tsc-hash: a727c630d4ac1b86e85eeef5f93c891ff28ac96696c47f2c4a0cf72b0552dd42
    /// tsc-span: _tsc.js:62756-62766
    pub(crate) fn get_infer_type_parameters(&mut self, node: NodeId) -> Vec<TypeId> {
        let Some(locals) = self.binder.locals_of(node) else {
            return Vec::new();
        };
        let symbols: Vec<SymbolId> = locals.values().copied().collect();
        let mut result = Vec::new();
        for symbol in symbols {
            if self
                .symbol_flags(symbol)
                .intersects(SymbolFlags::TYPE_PARAMETER)
            {
                result.push(self.get_declared_type_of_type_parameter(symbol));
            }
        }
        // tsgo sorts them with CompareTypes (checker.go:24339), which orders
        // type parameters by name; the order reaches the instantiation
        // mappers that order deferred references in a union.
        let order = crate::type_order::order_ctx!(self);
        let tables = &self.tables;
        result.sort_by(|a, b| tsc_types::type_order::compare_types(tables, &order, *a, *b));
        result
    }

    // ---- signature instantiation ----

    /// tsc-port: getSignatureInstantiation @6.0.3
    /// tsc-hash: 524fd5c11b79aba2d61c5d34ecf53ed5cad179d6d26bdbeed44c4a3bfcbee4a1
    /// tsc-span: _tsc.js:59886-59901
    ///
    /// The `inferredTypeParameters` arm (59888-59899, live since 7.4b's
    /// higher-order consumer): a single call-or-construct signature in
    /// the instantiated return type is re-published as a fresh generic
    /// signature over the inferred type parameters — both clones are
    /// per-call fresh (never cached), so the raw-field writes here are
    /// construction, not mutation. `newReturnType.mapper =
    /// instantiatedSignature.mapper` (59894) rides the dedicated links
    /// twin; the cloned outer signature seals the new return type into
    /// its Vacant slot.
    pub fn get_signature_instantiation(
        &mut self,
        signature: SignatureId,
        type_arguments: Option<&[TypeId]>,
        is_javascript: bool,
        inferred_type_parameters: Option<&[TypeId]>,
    ) -> CheckResult<SignatureId> {
        let type_parameters = self.signature_of(signature).type_parameters();
        let min_type_argument_count = self.get_min_type_argument_count(type_parameters);
        let arguments = type_arguments.unwrap_or_default();
        let parameter_count = type_parameters.map_or(0, <[TypeId]>::len);
        let filled;
        let arguments = if parameter_count == 0 {
            Some(&[][..])
        } else if !is_javascript && arguments.len() >= parameter_count {
            Some(arguments)
        } else {
            let parameters = type_parameters.map(tsc_types::TypeListCopy::new);
            filled = self.fill_missing_type_arguments(
                type_arguments,
                parameters.as_deref(),
                min_type_argument_count,
                is_javascript,
            )?;
            filled.as_deref()
        };
        let instantiated = self
            .get_signature_instantiation_without_filling_in_type_arguments(signature, arguments)?;
        if let Some(inferred_type_parameters) = inferred_type_parameters {
            let return_type = self.get_return_type_of_signature(instantiated)?;
            let return_signature = self.get_single_call_or_construct_signature(return_type)?;
            if let Some(return_signature) = return_signature {
                let new_return_signature = self.clone_signature(return_signature);
                self.signature_mut(new_return_signature)
                    .set_type_parameters(Some(
                        inferred_type_parameters.to_vec().into_boxed_slice(),
                    ));
                let new_return_type =
                    self.get_or_create_type_from_signature(new_return_signature)?;
                if let Some(mapper) = self.signature_of(instantiated).mapper {
                    self.retain_inference_mapper(Some(mapper));
                    // `newReturnType.mapper = instantiatedSignature.mapper`
                    // (59894): the isolated single-signature type was
                    // created for this clone a moment ago.
                    self.tables
                        .type_mut(new_return_type)
                        .set_isolated_signature_mapper(mapper);
                }
                let new_instantiated_signature = self.clone_signature(instantiated);
                self.set_fresh_signature_return_type(new_instantiated_signature, new_return_type);
                return Ok(new_instantiated_signature);
            }
        }
        Ok(instantiated)
    }

    /// tsc-port: getSignatureInstantiationWithoutFillingInTypeArguments @6.0.3
    /// tsc-hash: 03362d45cfd590dff1985e328708931e66df1b4d97c7473c41386b432b539c97
    /// tsc-span: _tsc.js:59902-59911
    pub fn get_signature_instantiation_without_filling_in_type_arguments(
        &mut self,
        signature: SignatureId,
        type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<SignatureId> {
        // The interned list id stands for tsc's getTypeListId string: equal
        // lists intern to one id, as they format to one string.
        let key = (
            signature,
            self.tables.intern_type_list(type_arguments.unwrap_or(&[])),
        );
        perf::bump(PerfCounter::SignatureInstantiationLookups);
        if let Some(&existing) = self.signature_instantiations.get(&key) {
            perf::bump(PerfCounter::SignatureInstantiationHits);
            return Ok(existing);
        }
        let instantiation = self.create_signature_instantiation(signature, type_arguments)?;
        self.signature_instantiations.insert(key, instantiation);
        Ok(instantiation)
    }

    /// tsc-port: createSignatureInstantiation @6.0.3
    /// tsc-hash: 30a64ba4b8cfa38a06629dff2b93e973e1665a3893b75df6827460068e5a6685
    /// tsc-span: _tsc.js:59912-59919
    pub(crate) fn create_signature_instantiation(
        &mut self,
        signature: SignatureId,
        type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<SignatureId> {
        let mapper = self.create_signature_type_mapper(signature, type_arguments)?;
        self.instantiate_signature(signature, mapper, /*erase_type_parameters*/ true)
    }

    /// tsc-port: instantiateSignatureInContextOf @6.0.3
    /// tsc-hash: afb072970e29fe1a61ec1ebcf9012610a61312d3fa91b4aa44fd4799ff6672ce
    /// tsc-span: _tsc.js:75910-75924
    ///
    /// `compare_types` is tsc's compareTypes parameter (None =
    /// createInferenceContext's compareTypesAssignable default): the
    /// higher-order caller (80809) passes None, the
    /// compareSignaturesRelated generic-source arm (64507) passes the
    /// RelationFrame worker with its loan PARKED on
    /// `relation_frame_loan` so the constraint clamp — including the
    /// re-entrant forward-slot resolutions through the non-fixing
    /// mapper's deferred thunks — compares under the live relation
    /// frame. A generic-rest contextual signature instantiates
    /// through the NON-fixing mapper; the ReturnType-priority return
    /// inference runs only for context-LESS callers (75917-75921).
    pub(crate) fn instantiate_signature_in_context_of(
        &mut self,
        signature: SignatureId,
        contextual_signature: SignatureId,
        inference_context: Option<crate::inference::InferenceContextId>,
        compare_types: Option<crate::inference::CompareTypesFn>,
    ) -> CheckResult<SignatureId> {
        let scope = self.inference_scope_start();
        let result = self.instantiate_signature_in_context_of_worker(
            signature,
            contextual_signature,
            inference_context,
            compare_types,
        );
        self.finish_inference_scope(scope);
        result
    }

    fn instantiate_signature_in_context_of_worker(
        &mut self,
        signature: SignatureId,
        contextual_signature: SignatureId,
        inference_context: Option<crate::inference::InferenceContextId>,
        compare_types: Option<crate::inference::CompareTypesFn>,
    ) -> CheckResult<SignatureId> {
        let type_parameters = self.get_type_parameters_for_mapper(signature)?;
        let context = self.create_inference_context(
            &type_parameters,
            Some(signature),
            InferenceFlags::NONE,
            compare_types,
        );
        let rest_type = self.get_effective_rest_type(contextual_signature)?;
        let generic_rest = rest_type.is_some_and(|rest_type| {
            self.tables
                .flags_of(rest_type)
                .intersects(TypeFlags::TYPE_PARAMETER)
        });
        let mapper = inference_context.map(|inference_context| {
            if generic_rest {
                self.inference_non_fixing_mapper(inference_context)
            } else {
                self.inference_mapper(inference_context)
            }
        });
        let source_signature = match mapper {
            Some(mapper) => self.instantiate_signature(contextual_signature, mapper, false)?,
            None => contextual_signature,
        };
        let inferences = self.inference_context(context).inferences.clone();
        self.apply_to_parameter_types_with_inferences(
            &inferences,
            source_signature,
            signature,
            InferencePriority::NONE,
            false,
        )?;
        if inference_context.is_none() {
            self.apply_to_return_types_with_inferences(
                &inferences,
                contextual_signature,
                signature,
                InferencePriority::RETURN_TYPE,
            )?;
        }
        let inferred_types = self.get_inferred_types(context)?;
        let is_javascript = self
            .signature_of(contextual_signature)
            .declaration
            .is_some_and(|declaration| self.is_in_js_file(declaration));
        self.get_signature_instantiation(signature, Some(&inferred_types), is_javascript, None)
    }

    /// tsc-port: getTypeParametersForMapper @6.0.3
    /// tsc-hash: cd7f932bd92c945acc5b3de55c7bc5fd2a29b02864a8bf93b0c535c4e955212f
    /// tsc-span: _tsc.js:59920-59922
    fn get_type_parameters_for_mapper(
        &mut self,
        signature: SignatureId,
    ) -> CheckResult<Vec<TypeId>> {
        let type_parameters = self
            .signature_of(signature)
            .cloned_type_parameters()
            .unwrap_or_default();
        let mut result = Vec::with_capacity(type_parameters.len());
        for tp in type_parameters {
            let mapper = self.tables.type_parameter_mapper(tp);
            result.push(self.instantiate_type(tp, mapper)?);
        }
        Ok(result)
    }

    /// tsc-port: createSignatureTypeMapper @6.0.3
    /// tsc-hash: 2167072b0631c8334655915c6cfd0df93e0aae46f1287a790f9c77d7390c8f4b
    /// tsc-span: _tsc.js:59923-59925
    fn create_signature_type_mapper(
        &mut self,
        signature: SignatureId,
        type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<MapperId> {
        let sources = self.get_type_parameters_for_mapper(signature)?;
        Ok(self.create_type_mapper(&sources, type_arguments))
    }

    /// tsc-port: getErasedSignature @6.0.3
    /// tsc-hash: c99518238cd42ff436e62cf150c82253ed618397b6471b3ab1af5a9b2dcb1fb5
    /// tsc-span: _tsc.js:59926-59928
    pub fn get_erased_signature(&mut self, signature: SignatureId) -> CheckResult<SignatureId> {
        if self.signature_of(signature).has_no_type_parameters() {
            return Ok(signature);
        }
        if let Some(cached) = self.signature_of(signature).erased_signature_cache() {
            return Ok(cached);
        }
        let erased = self.create_erased_signature(signature)?;
        self.signature_mut(signature)
            .set_erased_signature_cache(Some(erased));
        Ok(erased)
    }

    /// tsc-port: getCanonicalSignature @6.0.3
    /// tsc-hash: d8b9b3dd1a01d7566299fd86e2ba24ba923246d5040ded172e6048a601486901
    /// tsc-span: _tsc.js:59936-59938
    pub(crate) fn get_canonical_signature(
        &mut self,
        signature: SignatureId,
    ) -> CheckResult<SignatureId> {
        if self.signature_of(signature).has_no_type_parameters() {
            return Ok(signature);
        }
        if let Some(cached) = self.signature_of(signature).canonical_signature_cache() {
            return Ok(cached);
        }
        let canonical = self.create_canonical_signature(signature)?;
        self.signature_mut(signature)
            .set_canonical_signature_cache(Some(canonical));
        Ok(canonical)
    }

    /// tsc-port: createCanonicalSignature @6.0.3
    /// tsc-hash: 9c422fe1cf448e45e861ab71679e6e67d50a959e0f7e919bd7de4922c6036f50
    /// tsc-span: _tsc.js:59939-59945
    ///
    /// An INSTANTIATED type parameter (tp.target set) whose target
    /// carries no constraint re-canonicalizes to the target;
    /// everything else keeps the parameter itself.
    fn create_canonical_signature(&mut self, signature: SignatureId) -> CheckResult<SignatureId> {
        let type_parameters = self
            .signature_of(signature)
            .cloned_type_parameters()
            .expect("getCanonicalSignature gates on typeParameters (59937)");
        let mut type_arguments = Vec::with_capacity(type_parameters.len());
        for tp in type_parameters {
            let target = self.tables.type_parameter_target(tp);
            let argument = match target {
                Some(target) if self.get_constraint_of_type_parameter(target)?.is_none() => target,
                _ => tp,
            };
            type_arguments.push(argument);
        }
        let is_javascript = self
            .signature_of(signature)
            .declaration
            .is_some_and(|declaration| self.is_in_js_file(declaration));
        self.get_signature_instantiation(signature, Some(&type_arguments), is_javascript, None)
    }

    /// tsc-port: getBaseSignature @6.0.3
    /// tsc-hash: 9dd8fcaca94e9b5baeec2b92bbb1ec3e5822c62c7fa9edff319d38f695549d4a
    /// tsc-span: _tsc.js:59946-59967
    ///
    /// Type parameters erased to their base constraints: an n-1-round
    /// mapper fixpoint over the constraint list (inter-parameter
    /// references settle), then the eraser maps stragglers to unknown.
    /// The cache write sits in the 7.0t speculation assert net like
    /// the erased twin below.
    pub(crate) fn get_base_signature(
        &mut self,
        signature: SignatureId,
    ) -> CheckResult<SignatureId> {
        let Some(type_parameters) = self.signature_of(signature).cloned_type_parameters() else {
            return Ok(signature);
        };
        if let Some(cached) = self.signature_of(signature).base_signature_cache() {
            return Ok(cached);
        }
        let type_eraser = self.create_type_eraser(&type_parameters);
        let mut constraint_targets = Vec::with_capacity(type_parameters.len());
        for &tp in &type_parameters {
            let constraint = self.get_constraint_of_type_parameter(tp)?;
            constraint_targets.push(constraint.unwrap_or(self.tables.intrinsics.unknown));
        }
        let base_constraint_mapper =
            self.create_type_mapper(&type_parameters[..], Some(&constraint_targets[..]));
        let mut base_constraints = Vec::with_capacity(type_parameters.len());
        for &tp in &type_parameters {
            base_constraints.push(self.instantiate_type(tp, Some(base_constraint_mapper))?);
        }
        for _ in 0..type_parameters.len().saturating_sub(1) {
            base_constraints = self.instantiate_types(&base_constraints, base_constraint_mapper)?;
        }
        base_constraints = self.instantiate_types(&base_constraints, type_eraser)?;
        let final_mapper =
            self.create_type_mapper(&type_parameters[..], Some(&base_constraints[..]));
        let base = self.instantiate_signature(
            signature,
            final_mapper,
            /*erase_type_parameters*/ true,
        )?;
        self.signature_mut(signature)
            .set_base_signature_cache(Some(base));
        Ok(base)
    }

    /// tsc-port: createErasedSignature @6.0.3
    /// tsc-hash: dde837ead02ad3156d3060c7b3fe69207380e9bd55d1739c4c8d45437d62e74c
    /// tsc-span: _tsc.js:59929-59936
    fn create_erased_signature(&mut self, signature: SignatureId) -> CheckResult<SignatureId> {
        self.with_instantiation_type_list(|state, parameters| {
            parameters.extend_from_slice(
                state
                    .signature_of(signature)
                    .type_parameters()
                    .expect("getErasedSignature gates on typeParameters"),
            );
            let eraser = state.create_type_eraser(parameters);
            state.instantiate_signature(signature, eraser, /*erase_type_parameters*/ true)
        })
    }

    /// tsc-port: getMinTypeArgumentCount @6.0.3
    /// tsc-hash: dfce3f35d224b2fe0221f8f2c43a41b8588d33695d4fe8a3185a89b6c92db63a
    /// tsc-span: _tsc.js:59534-59544
    pub fn get_min_type_argument_count(&self, type_parameters: Option<&[TypeId]>) -> usize {
        let mut min_type_argument_count = 0;
        if let Some(type_parameters) = type_parameters {
            for (i, &tp) in type_parameters.iter().enumerate() {
                if !self.has_type_parameter_default(tp) {
                    min_type_argument_count = i + 1;
                }
            }
        }
        min_type_argument_count
    }

    /// tsc-port: hasTypeParameterDefault @6.0.3
    /// tsc-hash: f35b775fc1102e338bea994785e68aed68d84ba53644e507c0b7bbac3ebc48c5
    /// tsc-span: _tsc.js:59068-59070
    pub(crate) fn has_type_parameter_default(&self, tp: TypeId) -> bool {
        let Some(symbol) = self.tables.type_of(tp).symbol else {
            return false;
        };
        self.binder
            .symbol(symbol)
            .declarations()
            .iter()
            .any(|&declaration| {
                matches!(self.record_of(declaration).as_type_parameter(), Some(data) if self.kind_of(declaration) == SyntaxKind::TypeParameter
                            && data.r#default.is_some())
            })
    }

    /// tsgo-port: Checker.fillMissingTypeArguments @7.1 (checker.go:22418-22448)
    pub fn fill_missing_type_arguments(
        &mut self,
        type_arguments: Option<&[TypeId]>,
        type_parameters: Option<&[TypeId]>,
        _min_type_argument_count: usize,
        is_javascript_implicit_any: bool,
    ) -> CheckResult<Option<Vec<TypeId>>> {
        if type_parameters.is_none_or(|parameters| parameters.is_empty()) {
            return Ok(Some(Vec::new()));
        }
        let mut result = type_arguments.map(<[TypeId]>::to_vec).unwrap_or_default();
        self.fill_missing_type_arguments_in_place(
            &mut result,
            type_parameters,
            is_javascript_implicit_any,
        )?;
        Ok(Some(result))
    }

    pub(crate) fn fill_missing_type_arguments_in_place(
        &mut self,
        type_arguments: &mut Vec<TypeId>,
        type_parameters: Option<&[TypeId]>,
        is_javascript_implicit_any: bool,
    ) -> CheckResult<()> {
        let num_type_parameters = type_parameters.map_or(0, <[TypeId]>::len);
        if num_type_parameters == 0 {
            type_arguments.clear();
            return Ok(());
        }
        let num_type_arguments = type_arguments.len();
        // tsgo checker.go:22424 fills any short list (tsc also required the
        // minimum count, leaving a too-short list as written); tsgo keeps the
        // count parameter unread.
        if is_javascript_implicit_any || num_type_arguments < num_type_parameters {
            let type_parameters = type_parameters.expect("non-zero length implies a list");
            let result = type_arguments;
            result.resize(num_type_parameters, self.tables.intrinsics.error);
            let base_default_type = self.get_default_type_argument_type(is_javascript_implicit_any);
            for i in num_type_arguments..num_type_parameters {
                let mut default_type = self.get_default_from_type_parameter(type_parameters[i])?;
                if is_javascript_implicit_any {
                    if let Some(default) = default_type {
                        let unknown = self.tables.intrinsics.unknown;
                        let empty_object = self.empty_object_type;
                        if self.is_type_related_to(
                            default,
                            unknown,
                            crate::relate::RelationKind::Identity,
                        )? || self.is_type_related_to(
                            default,
                            empty_object,
                            crate::relate::RelationKind::Identity,
                        )? {
                            default_type = Some(self.tables.intrinsics.any);
                        }
                    }
                }
                result[i] = match default_type {
                    Some(default) => {
                        let mapper =
                            self.create_type_mapper(type_parameters, Some(result.as_slice()));
                        self.instantiate_type(default, Some(mapper))?
                    }
                    None => base_default_type,
                };
            }
            result.truncate(num_type_parameters);
            return Ok(());
        }
        Ok(())
    }

    /// tsc-port: getDefaultTypeArgumentType @6.0.3
    /// tsc-hash: 9fc8c6ef773571fb9228871cebd6ec4a0b7769bc7f6c55dd8ada3443b8d81687
    /// tsc-span: _tsc.js:69314-69316
    ///
    /// pub(crate) for getInferredType's default fold (69296), where
    /// the `isInJavaScriptFile` argument is the context's AnyDefault
    /// flag — no file probe involved.
    pub(crate) fn get_default_type_argument_type(&self, is_in_javascript_file: bool) -> TypeId {
        if is_in_javascript_file {
            self.tables.intrinsics.any
        } else {
            self.tables.intrinsics.unknown
        }
    }

    /// tsc-port: getResolvedTypeParameterDefault @6.0.3
    /// tsc-hash: f4e1b3c6ebb2cf0add27d57636d43c98124be4590317dee655d4cdbcb2811af0
    /// tsc-span: _tsc.js:59043-59062
    ///
    /// tsc's resolvingDefaultType in-flight sentinel is the checker's
    /// in-progress set: re-entry stamps circularConstraintType into the
    /// links slot (permanently, like tsc), the outer frame keeps a
    /// re-entry stamp over its own result, and an Err unwind leaves the
    /// slot Vacant (re-queryable).
    pub(crate) fn get_resolved_type_parameter_default(
        &mut self,
        tp: TypeId,
    ) -> CheckResult<TypeId> {
        if let Some(resolved) = self
            .links
            .type_cold()
            .type_parameter_default
            .get(tp)
            .resolved()
        {
            return Ok(resolved);
        }
        if self.type_parameter_defaults_in_progress.contains(&tp) {
            let circular = self.circular_constraint_type;
            self.links.set_type_parameter_default(tp, circular);
            return Ok(circular);
        }
        if let Some(target) = self.tables.type_parameter_target(tp) {
            let target_default = self.get_resolved_type_parameter_default(target)?;
            // tsc instantiates the sentinel types too — they carry no
            // type variables, so this is the identity for them.
            let mapper = self.tables.type_parameter_mapper(tp);
            let default = self.instantiate_type(target_default, mapper)?;
            self.links.set_type_parameter_default(tp, default);
            return Ok(default);
        }
        self.type_parameter_defaults_in_progress.push(tp);
        let default_declaration = self.tables.type_of(tp).symbol.and_then(|symbol| {
            self.binder
                .symbol(symbol)
                .declaration_list()
                .into_iter()
                .find_map(|declaration| match self.data_of(declaration) {
                    NodeData::TypeParameter(data)
                        if self.kind_of(declaration) == SyntaxKind::TypeParameter =>
                    {
                        data.r#default
                    }
                    _ => None,
                })
        });
        let computed = match default_declaration {
            Some(declaration) => self.get_type_from_type_node(declaration),
            None => Ok(self.no_constraint_type),
        };
        self.type_parameter_defaults_in_progress.pop();
        let default_type = computed?;
        // A re-entry may have stamped the circular sentinel while the
        // default resolved — tsc keeps the stamp (59057-59059).
        if let Some(stamped) = self
            .links
            .type_cold()
            .type_parameter_default
            .get(tp)
            .resolved()
        {
            return Ok(stamped);
        }
        self.links.set_type_parameter_default(tp, default_type);
        Ok(default_type)
    }

    /// tsc-port: getDefaultFromTypeParameter @6.0.3
    /// tsc-hash: bf3dd4b9c8399461bc5fdc2eb38cf01bedd9d4d55503d48e6a33c378b8f0cbf7
    /// tsc-span: _tsc.js:59061-59064
    pub fn get_default_from_type_parameter(&mut self, tp: TypeId) -> CheckResult<Option<TypeId>> {
        // tsgo checker.go:22388: any other type has no default.
        if !self
            .tables
            .flags_of(tp)
            .intersects(TypeFlags::TYPE_PARAMETER)
        {
            return Ok(None);
        }
        let default_type = self.get_resolved_type_parameter_default(tp)?;
        Ok((default_type != self.no_constraint_type
            && default_type != self.circular_constraint_type)
            .then_some(default_type))
    }

    // ---- mapType + string mapping ----

    /// tsc-port: mapType @6.0.3
    /// tsc-hash: 60df9dff52551306badb91844d59d835b9533cb48b538b3f9135664dfa87c3ad
    /// tsc-span: _tsc.js:70028-70051
    pub fn map_type(
        &mut self,
        ty: TypeId,
        mapper: &mut dyn FnMut(&mut Self, TypeId) -> CheckResult<Option<TypeId>>,
        no_reductions: bool,
    ) -> CheckResult<Option<TypeId>> {
        if self.tables.flags_of(ty).intersects(TypeFlags::NEVER) {
            return Ok(Some(ty));
        }
        if !self.tables.flags_of(ty).intersects(TypeFlags::UNION) {
            return mapper(self, ty);
        }
        // The list to map is read through a cursor (no copy): interned
        // lists never change while the mapper runs.
        let (origin, own_types) = match self.tables.type_of(ty).data {
            TypeData::Union { types, origin, .. } => (origin, types),
            _ => unreachable!("union flag implies union data"),
        };
        let types = match origin {
            Some(origin) if self.tables.flags_of(origin).intersects(TypeFlags::UNION) => {
                match self.tables.type_of(origin).data {
                    TypeData::Union { types, .. } => types,
                    _ => unreachable!("union flag implies union data"),
                }
            }
            _ => own_types,
        };
        self.with_instantiation_type_list(|state, mapped_types| {
            let mut types = state.tables.cursor(types);
            mapped_types.reserve(types.len());
            let mut changed = false;
            while let Some(t) = types.next(&state.tables) {
                let mapped = if state.tables.flags_of(t).intersects(TypeFlags::UNION) {
                    state.map_type(t, mapper, no_reductions)?
                } else {
                    mapper(state, t)?
                };
                changed = changed || mapped != Some(t);
                if let Some(mapped) = mapped {
                    mapped_types.push(mapped);
                }
            }
            if !changed {
                return Ok(Some(ty));
            }
            if mapped_types.is_empty() {
                return Ok(None);
            }
            let reduction = if no_reductions {
                UnionReduction::None
            } else {
                UnionReduction::Literal
            };
            Ok(Some(state.get_union_type_ex(mapped_types, reduction)?))
        })
    }

    /// tsc-port: getStringMappingType @6.0.3
    /// tsc-hash: 2a62cdc3f0f0656ad0c8eb91482fd7c48208dd263861d26d297dd9634a534857
    /// tsc-span: _tsc.js:62119-62128
    pub fn get_string_mapping_type(&mut self, symbol: SymbolId, ty: TypeId) -> CheckResult<TypeId> {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(TypeFlags::UNION | TypeFlags::NEVER) {
            let mapped = self.map_type(
                ty,
                &mut |state, t| state.get_string_mapping_type(symbol, t).map(Some),
                /*no_reductions*/ false,
            )?;
            return Ok(mapped.expect("string mapping over unions never drops members"));
        }
        if flags.intersects(TypeFlags::STRING_LITERAL) {
            let name = self.binder.symbol(symbol).escaped_name;
            if let Some(mapped) = self.tables.cached_literal_string_mapping(name, ty) {
                return Ok(mapped);
            }
            let kind = intrinsic_type_kind(name);
            let Some(tsc_types::LiteralValue::String(value)) = self.tables.literal_value(ty) else {
                unreachable!("string-literal flag implies string payload");
            };
            // A scalar input already has the encoding used by Rust's JS
            // case conversion. Only lone surrogates need the UTF-16 path.
            let mapped = if let Some(value) = value.as_str() {
                let mapped = apply_scalar_string_mapping(kind, value);
                self.tables.get_string_literal_type(mapped.as_str())
            } else {
                let value = tsc_types::TemplateText::from_js(value);
                let mapped = apply_string_mapping(kind, &value);
                self.tables.get_string_literal_type_from_text(&mapped)
            };
            self.tables.cache_literal_string_mapping(name, ty, mapped);
            return Ok(mapped);
        }
        if flags.intersects(TypeFlags::TEMPLATE_LITERAL) {
            let TypeData::TemplateLiteral(template) = self.tables.type_of(ty).data else {
                unreachable!("template flag implies template data");
            };
            let (new_texts, new_types) = self.apply_template_string_mapping(symbol, template)?;
            return self.get_template_literal_type_from_texts(&new_texts, &new_types);
        }
        // Mapping<Mapping<T>> === Mapping<T>
        if flags.intersects(TypeFlags::STRING_MAPPING)
            && Some(symbol) == self.tables.type_of(ty).symbol
        {
            return Ok(ty);
        }
        if flags.intersects(TypeFlags::ANY | TypeFlags::STRING | TypeFlags::STRING_MAPPING)
            || self.is_generic_index_type_state(ty)?
        {
            return Ok(self
                .tables
                .get_string_mapping_type_for_generic_type(symbol, ty));
        }
        // Mapping<`${number}`> / Mapping<`${bigint}`>
        if self.tables.is_pattern_literal_placeholder_type(ty) {
            let template =
                self.get_template_literal_type(&[String::new(), String::new()], &[ty])?;
            return Ok(self
                .tables
                .get_string_mapping_type_for_generic_type(symbol, template));
        }
        Ok(ty)
    }

    /// tsc-port: applyTemplateStringMapping @6.0.3
    /// tsc-hash: 4f34fe8f83e6b5fc210446cb6f574580374cef057031552a0e64c407a372f2c5
    /// tsc-span: _tsc.js:62142-62153
    fn apply_template_string_mapping(
        &mut self,
        symbol: SymbolId,
        template: tsc_types::TemplateLiteralId,
    ) -> CheckResult<(Vec<tsc_types::TemplateText>, Vec<TypeId>)> {
        let name = self.binder.symbol(symbol).escaped_name;
        let types = self.tables.template_literal(template).types;
        match intrinsic_type_kind(name) {
            Some(IntrinsicTypeKind::Uppercase) | Some(IntrinsicTypeKind::Lowercase) => {
                let upper = intrinsic_type_kind(name) == Some(IntrinsicTypeKind::Uppercase);
                // Text mapping is pure; borrow the stored payload before the
                // resolving type callbacks. The list cursor survives appends.
                let new_texts = self
                    .tables
                    .template_literal(template)
                    .texts
                    .iter()
                    .map(|text| js_template_text_case(text, upper))
                    .collect();
                let mut cursor = self.tables.cursor(types);
                let mut new_types = Vec::with_capacity(self.tables.list(types).len());
                while let Some(ty) = cursor.next(&self.tables) {
                    new_types.push(self.get_string_mapping_type(symbol, ty)?);
                }
                Ok((new_texts, new_types))
            }
            Some(IntrinsicTypeKind::Capitalize) | Some(IntrinsicTypeKind::Uncapitalize) => {
                let upper = intrinsic_type_kind(name) == Some(IntrinsicTypeKind::Capitalize);
                if self.tables.template_literal(template).texts[0].is_empty() {
                    let first = self.tables.list(types)[0];
                    let first = self.get_string_mapping_type(symbol, first)?;
                    let mut new_types = self.tables.list(types).to_vec();
                    new_types[0] = first;
                    Ok((
                        self.tables.template_literal(template).texts.to_vec(),
                        new_types,
                    ))
                } else {
                    let texts = &self.tables.template_literal(template).texts;
                    let first = js_template_text_capitalize(&texts[0], upper);
                    let mut new_texts = Vec::with_capacity(texts.len());
                    new_texts.push(first);
                    new_texts.extend_from_slice(&texts[1..]);
                    Ok((new_texts, self.tables.list(types).to_vec()))
                }
            }
            _ => Ok((
                self.tables.template_literal(template).texts.to_vec(),
                self.tables.list(types).to_vec(),
            )),
        }
    }

    /// tsc-port: isTypeMatchedByTemplateLiteralOrStringMapping @6.0.3
    /// tsc-hash: 17932b7f92e200b7fde380e72dfcd2adb1dcd7b62e47544505c9153217a00149
    /// tsc-span: _tsc.js:61447-61449
    pub(crate) fn is_type_matched_by_template_literal_or_string_mapping(
        &mut self,
        ty: TypeId,
        template: TypeId,
    ) -> CheckResult<bool> {
        if self
            .tables
            .flags_of(template)
            .intersects(TypeFlags::TEMPLATE_LITERAL)
        {
            self.is_type_matched_by_template_literal_type(ty, template)
        } else {
            self.is_member_of_string_mapping(ty, template)
        }
    }

    /// tsc-port: isMemberOfStringMapping @6.0.3
    /// tsc-hash: 2bb2682a95b2fa40480413f2a14136954a0774c53c23b8a95402e776550ccc42
    /// tsc-span: _tsc.js:68532-68549
    pub(crate) fn is_member_of_string_mapping(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<bool> {
        let target_flags = self.tables.flags_of(target);
        if target_flags.intersects(TypeFlags::ANY) {
            return Ok(true);
        }
        if target_flags.intersects(TypeFlags::STRING | TypeFlags::TEMPLATE_LITERAL) {
            return self.is_type_assignable_to(source, target);
        }
        if target_flags.intersects(TypeFlags::STRING_MAPPING) {
            let mut mapping_stack: Vec<SymbolId> = Vec::new();
            let mut inner = target;
            while self
                .tables
                .flags_of(inner)
                .intersects(TypeFlags::STRING_MAPPING)
            {
                let symbol = self
                    .tables
                    .type_of(inner)
                    .symbol
                    .expect("string-mapping types carry the intrinsic symbol");
                mapping_stack.insert(0, symbol);
                let TypeData::StringMapping { ty } = self.tables.type_of(inner).data else {
                    unreachable!("string-mapping flag implies string-mapping data");
                };
                inner = ty;
            }
            let mut mapped_source = source;
            for symbol in mapping_stack {
                mapped_source = self.get_string_mapping_type(symbol, mapped_source)?;
            }
            return Ok(mapped_source == source && self.is_member_of_string_mapping(source, inner)?);
        }
        Ok(false)
    }

    // ---- node utilities for the containsReference walker ----

    /// tsrs-native: scratch-backed child adapter around the syntax crate's
    /// forEachChild traversal; tsc passes callbacks directly. tsgo's
    /// reparser writes a JavaScript node's hosted JSDoc into its syntax
    /// (`jsdoc_hosted`), so its forEachChild also visits a function's or
    /// class's `@template` type parameters, a function's `@this` parameter
    /// type, a declaration's `@type` or `@param` type, a function's
    /// `@returns` type or whole-function `@type`, and the type of the cast
    /// wrapped around an expression.
    pub(crate) fn for_each_child_of(
        &mut self,
        node: NodeId,
        mut visit: impl FnMut(&mut Self, NodeId) -> CheckResult<bool>,
    ) -> CheckResult<bool> {
        let first = self.child_scratch.len();
        for_each_child(&Published, Published.node(node), |child| {
            self.child_scratch.push(child);
            false
        });
        if self.is_in_js_file(node) {
            let hosted = self.hosted_jsdoc(node);
            self.child_scratch
                .extend(self.reparsed_type_parameters(node));
            self.child_scratch
                .extend(self.reparsed_this_type_node(node));
            self.child_scratch.extend(hosted.type_of(node));
            self.child_scratch.extend(hosted.full_signature_of(node));
            self.child_scratch
                .extend(hosted.cast_of(node).map(|cast| cast.type_node));
        }
        let last = self.child_scratch.len();
        let result = (|| {
            for position in first..last {
                let child = self.child_scratch[position];
                if visit(self, child)? {
                    return Ok(true);
                }
            }
            Ok(false)
        })();
        self.child_scratch.truncate(first);
        result
    }

    /// tsc-port: isThisIdentifier @6.0.3
    /// tsc-hash: 3ce9be1698a352dc46a5450b942102356b37b37b66e694fb3b39e6eea72302f7
    /// tsc-span: _tsc.js:16698-16700
    pub(crate) fn is_this_identifier(&self, node: NodeId) -> bool {
        self.kind_of(node) == SyntaxKind::Identifier
            && self.identifier_name_of(node) == Some(tsc_types::known_name!("this"))
    }

    /// tsc-port: isNodeDescendantOf @6.0.3
    /// tsc-hash: 4fecae1da46379a5f34e9780afd471333c5b1f528f936788b1b0e19b4c85b026
    /// tsc-span: _tsc.js:15672-15678
    pub(crate) fn is_node_descendant_of(&self, node: NodeId, ancestor: NodeId) -> bool {
        let mut current = Some(node);
        while let Some(node) = current {
            if node == ancestor {
                return true;
            }
            current = self.parent_of(node);
        }
        false
    }

    /// tsc-port: isPartOfTypeNode @6.0.3
    /// tsc-hash: 55a9d46da576728e248042fc0ca94da1daed14019326a3d28b945c2fcfdea441
    /// tsc-span: _tsc.js:14190-14271
    pub fn is_part_of_type_node(&self, node: NodeId) -> bool {
        let kind = self.kind_of(node);
        if SyntaxKind::FirstTypeNode <= kind && kind <= SyntaxKind::LastTypeNode {
            return true;
        }
        match kind {
            SyntaxKind::AnyKeyword
            | SyntaxKind::UnknownKeyword
            | SyntaxKind::NumberKeyword
            | SyntaxKind::BigIntKeyword
            | SyntaxKind::StringKeyword
            | SyntaxKind::BooleanKeyword
            | SyntaxKind::SymbolKeyword
            | SyntaxKind::ObjectKeyword
            | SyntaxKind::UndefinedKeyword
            | SyntaxKind::NullKeyword
            | SyntaxKind::NeverKeyword => true,
            SyntaxKind::VoidKeyword => self
                .parent_of(node)
                .is_some_and(|parent| self.kind_of(parent) != SyntaxKind::VoidExpression),
            SyntaxKind::ExpressionWithTypeArguments => {
                self.is_part_of_type_expression_with_type_arguments(node)
            }
            SyntaxKind::TypeParameter => self.parent_of(node).is_some_and(|parent| {
                matches!(
                    self.kind_of(parent),
                    SyntaxKind::MappedType | SyntaxKind::InferType
                )
            }),
            SyntaxKind::Identifier
            | SyntaxKind::QualifiedName
            | SyntaxKind::PropertyAccessExpression
            | SyntaxKind::ThisKeyword => {
                let mut node = node;
                if kind == SyntaxKind::Identifier {
                    if let Some(parent) = self.parent_of(node) {
                        match self.data_of(parent) {
                            NodeData::QualifiedName(data) if data.right == Some(node) => {
                                node = parent;
                            }
                            NodeData::PropertyAccessExpression(data) if data.name == Some(node) => {
                                node = parent;
                            }
                            _ => {}
                        }
                    }
                }
                let Some(parent) = self.parent_of(node) else {
                    return false;
                };
                let parent_kind = self.kind_of(parent);
                if parent_kind == SyntaxKind::TypeQuery {
                    return false;
                }
                if parent_kind == SyntaxKind::ImportType {
                    return !matches!(
                        self.data_of(parent),
                        NodeData::ImportType(data) if data.is_type_of
                    );
                }
                if SyntaxKind::FirstTypeNode <= parent_kind
                    && parent_kind <= SyntaxKind::LastTypeNode
                {
                    return true;
                }
                match parent_kind {
                    SyntaxKind::ExpressionWithTypeArguments => {
                        self.is_part_of_type_expression_with_type_arguments(parent)
                    }
                    SyntaxKind::TypeParameter => {
                        matches!(
                            self.data_of(parent),
                            NodeData::TypeParameter(data) if data.constraint == Some(node)
                        )
                    }
                    SyntaxKind::JSDocTemplateTag => {
                        matches!(
                            self.data_of(parent),
                            NodeData::JSDocTemplateTag(data) if data.constraint == Some(node)
                        )
                    }
                    SyntaxKind::PropertyDeclaration
                    | SyntaxKind::PropertySignature
                    | SyntaxKind::Parameter
                    | SyntaxKind::VariableDeclaration
                    | SyntaxKind::FunctionDeclaration
                    | SyntaxKind::FunctionExpression
                    | SyntaxKind::ArrowFunction
                    | SyntaxKind::Constructor
                    | SyntaxKind::MethodDeclaration
                    | SyntaxKind::MethodSignature
                    | SyntaxKind::GetAccessor
                    | SyntaxKind::SetAccessor
                    | SyntaxKind::CallSignature
                    | SyntaxKind::ConstructSignature
                    | SyntaxKind::IndexSignature
                    | SyntaxKind::TypeAssertionExpression => {
                        self.type_annotation_of(parent) == Some(node)
                    }
                    SyntaxKind::CallExpression
                    | SyntaxKind::NewExpression
                    | SyntaxKind::TaggedTemplateExpression => {
                        let type_arguments = match self.data_of(parent) {
                            NodeData::CallExpression(data) => data.type_arguments,
                            NodeData::NewExpression(data) => data.type_arguments,
                            NodeData::TaggedTemplateExpression(data) => data.type_arguments,
                            _ => None,
                        };
                        self.nodes_of(type_arguments).contains(&node)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// tsc-port: isPartOfTypeExpressionWithTypeArguments @6.0.3
    /// tsc-hash: 0f2387b198c4ceea64de5780c0199fd0d2a34cbe4abfa7d56c44b4a3e891da24
    /// tsc-span: _tsc.js:14272-14274
    fn is_part_of_type_expression_with_type_arguments(&self, node: NodeId) -> bool {
        let Some(parent) = self.parent_of(node) else {
            return false;
        };
        match self.kind_of(parent) {
            SyntaxKind::JSDocImplementsTag | SyntaxKind::JSDocAugmentsTag => true,
            SyntaxKind::HeritageClause => {
                !self.is_expression_with_type_arguments_in_class_extends_clause(node)
            }
            _ => false,
        }
    }

    /// tsc-port: isExpressionWithTypeArgumentsInClassExtendsClause @6.0.3
    /// tsc-hash: dd340f3e994ad8dcb7bf28a1f3de22f232fe32c4364e2df5a607fff05a048c84
    /// tsc-span: _tsc.js:17125-17127
    pub(crate) fn is_expression_with_type_arguments_in_class_extends_clause(
        &self,
        node: NodeId,
    ) -> bool {
        if self.kind_of(node) != SyntaxKind::ExpressionWithTypeArguments {
            return false;
        }
        self.parent_of(node)
            .is_some_and(|parent| match self.kind_of(parent) {
                SyntaxKind::HeritageClause => self.parent_of(parent).is_some_and(|class_like| {
                    matches!(
                        self.kind_of(class_like),
                        SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
                    ) && self.heritage_clause_is_extends(parent)
                }),
                SyntaxKind::JSDocAugmentsTag => {
                    self.get_effective_jsdoc_host(parent).is_some_and(|host| {
                        matches!(
                            self.kind_of(host),
                            SyntaxKind::ClassDeclaration | SyntaxKind::ClassExpression
                        )
                    })
                }
                _ => false,
            })
    }
}

/// The existing case mapping for a borrowed scalar string. Capitalize
/// transforms one UTF-16 unit: an initial supplementary scalar is unchanged.
fn apply_scalar_string_mapping(kind: Option<IntrinsicTypeKind>, value: &str) -> String {
    match kind {
        Some(IntrinsicTypeKind::Uppercase) => js_to_upper_case(value),
        Some(IntrinsicTypeKind::Lowercase) => js_to_lower_case(value),
        Some(IntrinsicTypeKind::Capitalize | IntrinsicTypeKind::Uncapitalize) => {
            let Some(first) = value.chars().next().filter(|first| first.len_utf16() == 1) else {
                return value.to_owned();
            };
            let mut mapped = if kind == Some(IntrinsicTypeKind::Capitalize) {
                first.to_uppercase().to_string()
            } else {
                first.to_lowercase().to_string()
            };
            mapped.push_str(&value[first.len_utf8()..]);
            mapped
        }
        _ => value.to_owned(),
    }
}

/// tsc-port: applyStringMapping @6.0.3
/// tsc-hash: 03303706c2ff1cce6253350ab983e924aec70581fee678721dfdeeaf6e680e72
/// tsc-span: _tsc.js:62129-62141
pub(crate) fn apply_string_mapping(
    kind: Option<IntrinsicTypeKind>,
    value: &tsc_types::TemplateText,
) -> tsc_types::TemplateText {
    match kind {
        Some(IntrinsicTypeKind::Uppercase) => js_template_text_case(value, true),
        Some(IntrinsicTypeKind::Lowercase) => js_template_text_case(value, false),
        Some(IntrinsicTypeKind::Capitalize) => js_template_text_capitalize(value, true),
        Some(IntrinsicTypeKind::Uncapitalize) => js_template_text_capitalize(value, false),
        _ => value.clone(),
    }
}

#[cfg(test)]
#[path = "../tests/unit/instantiate/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "../tests/unit/instantiate/class_container_tests.rs"]
mod class_container_tests;

#[cfg(test)]
#[path = "../tests/unit/instantiate/containment_cache_tests.rs"]
mod containment_cache_tests;
