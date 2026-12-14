//! Subtype/StrictSubtype activation (m3-types-relations-steps.md stage
//! 4.8): the Subtype-capable getUnionType twin with removeSubtypes,
//! the template-literal string reduction that needed the engine, and
//! getCommonSupertype.
//!
//! Twin rule (INVARIANT): every union built from CHECKER code — type
//! nodes (annotate), property synthesis (structural), cross-product
//! distribution (intersect), literal base-typing (engine) — routes
//! through get_union_type_ex/get_union_type_ex_with_origin here, so
//! Subtype reduction and the string-literal ∪ template reduction can
//! fire. The tables-side get_union_type is ONLY for unions built
//! inside pure tables constructors. Residual (ledgered in tables):
//! those tables-internal unions — template-literal distribution and
//! the tuple rest-window — skip the string-literal-vs-template
//! reduction until the constructors move checker-side with M4.

use tsc_diagnostics::gen as diagnostics;
use tsc_types::{TypeData, TypeFlags, TypeId, UnionOfUnionKey, UnionReduction};

use crate::relate::RelationKind;
use crate::state::{CheckResult, CheckerState};
use tsc_types::perf::{self, PerfCounter};

impl<'a> CheckerState<'a> {
    /// tsc-port: isTypeSubtypeOf @6.0.3
    /// tsc-hash: 6c987b105e7c93ba9a28ac8aeb98020ec479f32b55236d7c3f346af47dd04617
    /// tsc-span: _tsc.js:63913-63915
    pub fn is_type_subtype_of(&mut self, source: TypeId, target: TypeId) -> CheckResult<bool> {
        self.is_type_related_to(source, target, RelationKind::Subtype)
    }

    /// tsc-port: isTypeStrictSubtypeOf @6.0.3
    /// tsc-hash: 05eb05f56c80a831b621a9d088f260f0fb71ec0d1c13ea6a0186bf5082ca63eb
    /// tsc-span: _tsc.js:63916-63918
    pub fn is_type_strict_subtype_of(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<bool> {
        self.is_type_related_to(source, target, RelationKind::StrictSubtype)
    }

    /// tsc-port: getUnionType @6.0.3
    /// tsc-hash: c0f3627f0a6e1cabf66d5b8cc24eabef75b60fe2d963fad1203f40d2543baf83
    /// tsc-span: _tsc.js:61505-61531
    ///
    /// tsc-port: getUnionTypeWorker @6.0.3
    /// tsc-hash: 93f55d81bb79032838d9e61c845728d71878ed18b25fb3c0463b2fc0aae692a1
    /// tsc-span: _tsc.js:61532-61585
    ///
    /// The checker-side twin: identical to the tables worker plus the
    /// engine-dependent reductions — UnionReduction::Subtype runs
    /// removeSubtypes (61553-61558; None on overflow → errorType) and
    /// the string-literal ∪ template mix runs
    /// removeStringLiteralsMatchedByTemplateLiterals (61547-61549).
    /// removeConstrainedTypeVariables (61550-61552) runs live since
    /// M4 5.1c (constrained type variables are constructible).
    pub fn get_union_type_ex(
        &mut self,
        types: &[TypeId],
        reduction: UnionReduction,
    ) -> CheckResult<TypeId> {
        self.get_union_type_ex_with_origin(types, reduction, None, None, None)
    }

    /// The origin-carrying entry (the `origin` parameter at 61505);
    /// the fast-path cache is bypassed when an origin rides along,
    /// exactly as tsc's `!origin` guard does.
    /// tsc-port: getUnionType @6.0.3
    /// tsc-hash: c0f3627f0a6e1cabf66d5b8cc24eabef75b60fe2d963fad1203f40d2543baf83
    /// tsc-span: _tsc.js:61505-61531
    pub fn get_union_type_ex_with_origin(
        &mut self,
        types: &[TypeId],
        reduction: UnionReduction,
        alias_symbol: Option<tsc_binder::SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
        origin: Option<TypeId>,
    ) -> CheckResult<TypeId> {
        if types.len() >= 2 {
            return self.get_union_type_front_cached(
                types,
                reduction,
                alias_symbol,
                alias_type_arguments,
                origin,
            );
        }
        self.get_union_type_ex_uncached(
            types,
            reduction,
            alias_symbol,
            alias_type_arguments,
            origin,
        )
    }

    /// The original entry, including the two-union cache. Shadow verification
    /// calls this directly, so it bypasses only the new front cache.
    pub(crate) fn get_union_type_ex_uncached(
        &mut self,
        types: &[TypeId],
        reduction: UnionReduction,
        alias_symbol: Option<tsc_binder::SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
        origin: Option<TypeId>,
    ) -> CheckResult<TypeId> {
        if types.is_empty() {
            return Ok(self.tables.intrinsics.never);
        }
        if types.len() == 1 {
            return Ok(types[0]);
        }
        let origin_free_pair = types.len() == 2 && origin.is_none();
        if origin_free_pair
            && (self.tables.flags_of(types[0]).intersects(TypeFlags::UNION)
                || self.tables.flags_of(types[1]).intersects(TypeFlags::UNION))
        {
            let alias = self.tables.alias_key(alias_symbol, alias_type_arguments);
            let key = UnionOfUnionKey::of(types, reduction, alias);
            if let Some(id) = self.tables.union_of_union_types_get(key) {
                return Ok(id);
            }
            let id = self.get_union_type_ex_worker(
                types,
                reduction,
                alias_symbol,
                alias_type_arguments,
                None,
                false,
            )?;
            self.tables.union_of_union_types_insert(key, id);
            return Ok(id);
        }
        // Any origin-free pair reaching this point passed both union flag checks.
        self.get_union_type_ex_worker(
            types,
            reduction,
            alias_symbol,
            alias_type_arguments,
            origin,
            origin_free_pair,
        )
    }

    fn get_union_type_ex_worker(
        &mut self,
        types: &[TypeId],
        reduction: UnionReduction,
        alias_symbol: Option<tsc_binder::SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
        origin: Option<TypeId>,
        non_union_pair: bool,
    ) -> CheckResult<TypeId> {
        self.with_instantiation_type_list(|state, type_set| {
            #[cfg(feature = "perf-counters")]
            perf::union_collection(perf::UnionCollectionSite::Checker, types.len());
            let ctx = crate::type_order::order_ctx!(state);
            let includes = match ctx.order() {
                Some(order) if non_union_pair => {
                    state
                        .tables
                        .collect_non_union_pair(order, type_set, [types[0], types[1]])
                }
                order => state.tables.add_types_to_union(order, type_set, 0, types),
            };
            state.get_union_type_ex_with_buffer(
                types,
                reduction,
                alias_symbol,
                alias_type_arguments,
                origin,
                type_set,
                includes,
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn get_union_type_ex_with_buffer(
        &mut self,
        types: &[TypeId],
        reduction: UnionReduction,
        alias_symbol: Option<tsc_binder::SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
        origin: Option<TypeId>,
        type_set: &mut Vec<TypeId>,
        includes: i32,
    ) -> CheckResult<TypeId> {
        if reduction != UnionReduction::None {
            if includes & TypeFlags::ANY_OR_UNKNOWN.bits() != 0 {
                return Ok(if includes & TypeFlags::ANY.bits() != 0 {
                    if includes & TypeFlags::INCLUDES_WILDCARD.bits() != 0 {
                        self.tables.intrinsics.wildcard
                    } else if includes & TypeFlags::INCLUDES_ERROR.bits() != 0 {
                        self.tables.intrinsics.error
                    } else {
                        self.tables.intrinsics.any
                    }
                } else {
                    self.tables.intrinsics.unknown
                });
            }
            if includes & TypeFlags::UNDEFINED.bits() != 0
                && type_set.len() >= 2
                && type_set[0] == self.tables.intrinsics.undefined
                && type_set[1] == self.tables.intrinsics.missing
            {
                type_set.remove(1);
            }
            if includes
                & (TypeFlags::ENUM.bits()
                    | TypeFlags::LITERAL.bits()
                    | TypeFlags::UNIQUE_ES_SYMBOL.bits()
                    | TypeFlags::TEMPLATE_LITERAL.bits()
                    | TypeFlags::STRING_MAPPING.bits())
                != 0
                || (includes & TypeFlags::VOID.bits() != 0
                    && includes & TypeFlags::UNDEFINED.bits() != 0)
            {
                let ctx = crate::type_order::order_ctx!(self);
                self.tables.remove_redundant_literal_types(
                    ctx.order(),
                    type_set,
                    includes,
                    /*reduce_void_undefined*/ reduction == UnionReduction::Subtype,
                );
            }
            if includes & TypeFlags::STRING_LITERAL.bits() != 0
                && includes
                    & (TypeFlags::TEMPLATE_LITERAL.bits() | TypeFlags::STRING_MAPPING.bits())
                    != 0
            {
                self.union_front_cache.impure += 1;
                self.impure_union_reductions = self.impure_union_reductions.wrapping_add(1);
                self.remove_string_literals_matched_by_template_literals(type_set)?;
            }
            if includes & TypeFlags::INCLUDES_CONSTRAINED_TYPE_VARIABLE.bits() != 0 {
                self.union_front_cache.impure += 1;
                self.impure_union_reductions = self.impure_union_reductions.wrapping_add(1);
                self.remove_constrained_type_variables(type_set)?;
            }
            if reduction == UnionReduction::Subtype
                && !self.remove_subtypes(type_set, includes & TypeFlags::OBJECT.bits() != 0)?
            {
                return Ok(self.tables.intrinsics.error);
            }
            if type_set.is_empty() {
                return Ok(if includes & TypeFlags::NULL.bits() != 0 {
                    if includes & TypeFlags::INCLUDES_NON_WIDENING_TYPE.bits() != 0 {
                        self.tables.intrinsics.null
                    } else {
                        self.tables.intrinsics.null_widening
                    }
                } else if includes & TypeFlags::UNDEFINED.bits() != 0 {
                    if includes & TypeFlags::INCLUDES_NON_WIDENING_TYPE.bits() != 0 {
                        self.tables.intrinsics.undefined
                    } else {
                        self.tables.intrinsics.undefined_widening
                    }
                } else {
                    self.tables.intrinsics.never
                });
            }
        }
        let ctx = crate::type_order::order_ctx!(self);
        Ok(self.tables.finish_union_type_set(
            ctx.order(),
            type_set,
            includes,
            types,
            alias_symbol,
            alias_type_arguments,
            origin,
        ))
    }

    /// tsc-port: removeStringLiteralsMatchedByTemplateLiterals @6.0.3
    /// tsc-hash: 192c4f18f0b5a7c1addfb4212dc8d8154dff602a659a4841afc5dcf1d08306ea
    /// tsc-span: _tsc.js:61434-61446
    ///
    /// tsc-port: isTypeMatchedByTemplateLiteralOrStringMapping @6.0.3
    /// tsc-hash: 17932b7f92e200b7fde380e72dfcd2adb1dcd7b62e47544505c9153217a00149
    /// tsc-span: _tsc.js:61447-61449
    ///
    /// The StringMapping arm is dead until M4 intrinsic aliases.
    /// tsc-port: removeConstrainedTypeVariables @6.0.3
    /// tsc-hash: c64cdc1ff09776e89bf48dbb3369491276221fc2c4f63bdbdee72e6c7c46e2ae
    /// tsc-span: _tsc.js:61450-61484
    ///
    /// `(T & A) | (T & B) | ...` collapses to `T` when the
    /// IsConstrainedTypeVariable intersections' primitive sides cover
    /// T's base constraint.
    fn remove_constrained_type_variables(&mut self, types: &mut Vec<TypeId>) -> CheckResult<()> {
        let constrained_members = |state: &Self, t: TypeId| -> Option<(TypeId, TypeId)> {
            if !state.tables.flags_of(t).intersects(TypeFlags::INTERSECTION)
                || !state
                    .tables
                    .object_flags_of(t)
                    .intersects(tsc_types::ObjectFlags::IS_CONSTRAINED_TYPE_VARIABLE)
            {
                return None;
            }
            let TypeData::Intersection { types: members } = state.tables.type_of(t).data else {
                unreachable!("intersection flag implies intersection data");
            };
            let members = state.tables.list(members);
            let index = usize::from(
                !state
                    .tables
                    .flags_of(members[0])
                    .intersects(TypeFlags::TYPE_VARIABLE),
            );
            Some((members[index], members[1 - index]))
        };
        let mut type_variables: Vec<TypeId> = Vec::new();
        for &t in types.iter() {
            if let Some((type_variable, _)) = constrained_members(self, t) {
                if !type_variables.contains(&type_variable) {
                    type_variables.push(type_variable);
                }
            }
        }
        for type_variable in type_variables {
            let mut primitives: Vec<TypeId> = Vec::new();
            for &t in types.iter() {
                if let Some((candidate, primitive)) = constrained_members(self, t) {
                    if candidate == type_variable {
                        let ctx = crate::type_order::order_ctx!(self);
                        tsc_types::type_order::insert_type(
                            &self.tables,
                            ctx.order(),
                            &mut primitives,
                            primitive,
                        );
                    }
                }
            }
            // The intersections were BORN with IsConstrainedTypeVariable
            // in getIntersectionType step 6, which requires a present
            // base constraint (intersect.rs) — tsc dereferences it
            // unconditionally here.
            let constraint = self
                .get_base_constraint_of_type(type_variable)?
                .expect("IsConstrainedTypeVariable implies a base constraint");
            let ctx = crate::type_order::order_ctx!(self);
            let order = ctx.order();
            if self.every_type(constraint, |state, t| {
                tsc_types::type_order::contains_type(&state.tables, order, &primitives, t)
            }) {
                let mut i = types.len();
                while i > 0 {
                    i -= 1;
                    let t = types[i];
                    if let Some((candidate, primitive)) = constrained_members(self, t) {
                        if candidate == type_variable
                            && tsc_types::type_order::contains_type(
                                &self.tables,
                                order,
                                &primitives,
                                primitive,
                            )
                        {
                            types.remove(i);
                        }
                    }
                }
                tsc_types::type_order::insert_type(&self.tables, order, types, type_variable);
            }
        }
        Ok(())
    }

    /// Group patterns with fixed prefixes by their first two UTF-16
    /// units. These are necessary for the end test below, even when only
    /// half a surrogate pair is fixed. Each bucket keeps the original
    /// order of all possible matches. A short prefix or a string mapping
    /// keeps the full ordered scan.
    fn template_prefix_groups(
        &self,
        templates: &[TypeId],
    ) -> Option<rustc_hash::FxHashMap<[u16; 2], Vec<TypeId>>> {
        let mut groups = rustc_hash::FxHashMap::<_, Vec<_>>::default();
        for &template in templates {
            let TypeData::TemplateLiteral(id) = self.tables.type_of(template).data else {
                return None;
            };
            let first = &self.tables.template_literal(id).texts[0];
            let key = *first.units().first_chunk::<2>()?;
            groups.entry(key).or_default().push(template);
        }
        Some(groups)
    }

    fn remove_string_literals_matched_by_template_literals(
        &mut self,
        types: &mut Vec<TypeId>,
    ) -> CheckResult<()> {
        let templates: Vec<TypeId> = types
            .iter()
            .copied()
            .filter(|&t| self.tables.is_pattern_literal_type(t))
            .collect();
        if templates.is_empty() {
            return Ok(());
        }
        // Amortize the index only across a large cross product.
        let groups = if templates.len() >= 16 && types.len() - templates.len() >= 16 {
            self.template_prefix_groups(&templates)
        } else {
            None
        };
        let mut i = types.len();
        while i > 0 {
            i -= 1;
            let t = types[i];
            if !self
                .tables
                .flags_of(t)
                .intersects(TypeFlags::STRING_LITERAL)
            {
                continue;
            }
            let candidates = if let Some(groups) = &groups {
                let Some(tsc_types::LiteralValue::String(value)) = self.tables.literal_value(t)
                else {
                    unreachable!("string-literal flag implies string payload");
                };
                let mut units = value.code_units();
                let (Some(a), Some(b)) = (units.next(), units.next()) else {
                    continue;
                };
                let Some(bucket) = groups.get(&[a, b]) else {
                    continue;
                };
                bucket
            } else {
                &templates
            };
            let mut matched = false;
            for &template in candidates {
                if self
                    .tables
                    .flags_of(template)
                    .intersects(TypeFlags::TEMPLATE_LITERAL)
                {
                    let Some(tsc_types::LiteralValue::String(value)) = self.tables.literal_value(t)
                    else {
                        unreachable!("string-literal flag implies string payload");
                    };
                    // The matcher starts with this pure borrowed-text rejection.
                    if !self.literal_fits_template_ends(value, template) {
                        continue;
                    }
                }
                if self.is_type_matched_by_template_literal_or_string_mapping(t, template)? {
                    matched = true;
                    break;
                }
            }
            if matched {
                types.remove(i);
            }
        }
        Ok(())
    }

    /// tsc-port: removeSubtypes @6.0.3
    /// tsc-hash: 9508e141ff54bc861e94ce761bb80ab314208438926a55dd5e018d722da6929a
    /// tsc-span: _tsc.js:61368-61421
    ///
    /// Returns None on the complexity overflow after reporting TS2590 at
    /// `currentNode`; the caller then yields `errorType`. Constrained type
    /// parameters compare once against the union of all other candidates,
    /// while two class targets reduce only along an actual derivation chain.
    fn remove_subtypes(
        &mut self,
        types: &mut Vec<TypeId>,
        has_object_types: bool,
    ) -> CheckResult<bool> {
        if types.len() < 2 {
            return Ok(true);
        }
        let id = self.tables.intern_type_list(types);
        perf::bump(PerfCounter::SubtypeReductionLookups);
        if let Some(cached) = self.subtype_reduction_cache.get(&id) {
            perf::bump(PerfCounter::SubtypeReductionHits);
            types.clear();
            types.extend_from_slice(cached);
            return Ok(true);
        }
        let mut has_empty_object = false;
        if has_object_types {
            for &t in types.iter() {
                if self.tables.flags_of(t).intersects(TypeFlags::OBJECT)
                    && !self.tables.is_tuple_type(t)
                {
                    let members = self.resolve_structured_type_members(t)?;
                    let resolved = self.members_of(members);
                    if resolved.properties.is_empty()
                        && !resolved.has_signatures()
                        && resolved.index_infos().is_empty()
                    {
                        has_empty_object = true;
                        break;
                    }
                }
            }
        }
        let len = types.len();
        // tsrs H3.6: sources often share the discriminant name. Resolve a
        // target's property lazily on its first comparison, then reuse it.
        let mut key_types = rustc_hash::FxHashMap::<TypeId, Option<TypeId>>::default();
        let mut key_types_of = None;
        let mut i = len;
        let mut count = 0usize;
        while i > 0 {
            i -= 1;
            let source = types[i];
            let source_flags = self.tables.flags_of(source);
            if has_empty_object || source_flags.intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE) {
                let source_has_union_constraint =
                    if source_flags.intersects(TypeFlags::TYPE_PARAMETER) {
                        let constraint = self.get_base_constraint_or_type(source)?;
                        self.tables
                            .flags_of(constraint)
                            .intersects(TypeFlags::UNION)
                    } else {
                        false
                    };
                if source_has_union_constraint {
                    let other_union = self.with_instantiation_type_list(|state, other_types| {
                        other_types.extend(types.iter().copied().map(|candidate| {
                            if candidate == source {
                                state.tables.intrinsics.never
                            } else {
                                candidate
                            }
                        }));
                        state.get_union_type_ex(other_types, UnionReduction::Literal)
                    })?;
                    if self.is_type_strict_subtype_of(source, other_union)? {
                        types.remove(i);
                    }
                    continue;
                }
                // The key-property fast filter (61389-61391).
                let key_property = if source_flags.intersects(TypeFlags::from_bits(
                    TypeFlags::OBJECT.bits()
                        | TypeFlags::INTERSECTION.bits()
                        | TypeFlags::INSTANTIABLE_NON_PRIMITIVE.bits(),
                )) {
                    let mut found = None;
                    for prop in self.get_properties_of_type(source)? {
                        let prop_type = self.get_type_of_symbol(prop)?;
                        if self.is_unit_type(prop_type) {
                            let name = self.binder.symbol(prop).escaped_name;
                            let regular = self.regular_type_of_literal_type(prop_type);
                            found = Some((name, regular));
                            break;
                        }
                    }
                    found
                } else {
                    None
                };
                for j in 0..types.len() {
                    let target = types[j];
                    if source == target {
                        continue;
                    }
                    if count == 100_000 {
                        let estimated = count / (len - i) * len;
                        if estimated > 1_000_000 {
                            self.trace_instant("removeSubtypes_DepthLimit", || {
                                tsc_types::tracing::Args::new().with("estimatedCount", estimated)
                            });
                            self.error_at(
                                self.current_node,
                                &diagnostics::Expression_produces_a_union_type_that_is_too_complex_to_represent,
                                &[],
                            );
                            return Ok(false);
                        }
                    }
                    count += 1;
                    if let Some((key_name, key_type)) = &key_property {
                        if self
                            .tables
                            .flags_of(target)
                            .intersects(TypeFlags::from_bits(
                                TypeFlags::OBJECT.bits()
                                    | TypeFlags::INTERSECTION.bits()
                                    | TypeFlags::INSTANTIABLE_NON_PRIMITIVE.bits(),
                            ))
                        {
                            let stamp = (*key_name, self.links.members_reset_epoch);
                            if key_types_of != Some(stamp) {
                                key_types.clear();
                                key_types_of = Some(stamp);
                            }
                            let t = if self.members_resolving != 0 {
                                self.get_type_of_property_of_type(target, key_name)?
                            } else if let Some(&cached) = key_types.get(&target) {
                                cached
                            } else {
                                let t = self.get_type_of_property_of_type(target, key_name)?;
                                // A reset during this query must not publish a stale answer.
                                if self.links.members_reset_epoch == stamp.1 {
                                    key_types.insert(target, t);
                                }
                                t
                            };
                            if let Some(t) = t {
                                if self.is_unit_type(t)
                                    && self.regular_type_of_literal_type(t) != *key_type
                                {
                                    continue;
                                }
                            }
                        }
                    }
                    // tsgo keeps the global empty object types against an
                    // empty anonymous type with a symbol, such as a written
                    // `{}` (checker.go:26472-26474), so `v || {}` with an
                    // `unknown` v stays the non-literal `{}`.
                    if (source == self.empty_object_type
                        || source == self.unknown_empty_object_type)
                        && self.tables.type_of(target).symbol.is_some()
                        && self.is_empty_anonymous_object_type(target)?
                    {
                        continue;
                    }
                    let source_is_class = self
                        .tables
                        .object_flags_of(self.get_target_type(source))
                        .intersects(tsc_types::ObjectFlags::CLASS);
                    let target_is_class = self
                        .tables
                        .object_flags_of(self.get_target_type(target))
                        .intersects(tsc_types::ObjectFlags::CLASS);
                    if self.is_type_strict_subtype_of(source, target)?
                        && (!source_is_class
                            || !target_is_class
                            || self.is_type_derived_from(source, target)?)
                    {
                        // W2c: which member survives a removal between two
                        // shard-local types can depend on their id order (a
                        // mutual-subtype tie). Noted conservatively from the
                        // outcome already observed; no extra relation query.
                        self.order_guard.note(
                            crate::order_guard::OrderReason::SUBTYPE_TIE,
                            [source, target],
                        );
                        types.remove(i);
                        break;
                    }
                }
            }
        }
        // The reduction is a pure cache (tsc's subtypeReductionCache).
        self.subtype_reduction_cache.insert(id, types.clone());
        Ok(true)
    }

    /// tsc-port: getCommonSupertype @6.0.3
    /// tsc-hash: b138ffd79908d0133ab11dba75b0c50b41289c986f217e206cec63b98e3b5e42
    /// tsc-span: _tsc.js:67650-67657
    ///
    /// tsc-port: getSingleCommonSupertype @6.0.3
    /// tsc-hash: 26a0b52f2071b024b2973f931cacb18f3142ce7707437adff36dcbe288b3b981
    /// tsc-span: _tsc.js:67658-67661
    ///
    /// Consumed by widening JOINs (M6); ported with the stage per the
    /// steps doc.
    pub fn get_common_supertype(&mut self, types: &[TypeId]) -> CheckResult<TypeId> {
        if types.len() == 1 {
            return Ok(types[0]);
        }
        let primary_types: Vec<TypeId> = if self.tables.strict_null_checks {
            types
                .iter()
                .map(|&t| {
                    self.tables.filter_type(t, |tables, u| {
                        !tables.flags_of(u).intersects(TypeFlags::NULLABLE)
                    })
                })
                .collect()
        } else {
            types.to_vec()
        };
        let supertype_or_union = if self.literal_types_with_same_base_type(&primary_types)? {
            self.get_union_type_ex(&primary_types, UnionReduction::Literal)?
        } else {
            self.get_single_common_supertype(&primary_types)?
        };
        if primary_types == types {
            return Ok(supertype_or_union);
        }
        let combined = self.get_combined_type_flags(types);
        Ok(self.get_nullable_type(supertype_or_union, combined & TypeFlags::NULLABLE.bits()))
    }

    fn get_single_common_supertype(&mut self, types: &[TypeId]) -> CheckResult<TypeId> {
        // W2c: reduce-left picks a representative; with two shard-local
        // candidates the pick can depend on their id order.
        self.order_guard.note(
            crate::order_guard::OrderReason::REPRESENTATIVE,
            types.iter().copied(),
        );
        let mut candidate = types[0];
        for &t in &types[1..] {
            if self.is_type_strict_subtype_of(candidate, t)? {
                candidate = t;
            }
        }
        let mut all = true;
        for &t in types {
            if t != candidate && !self.is_type_strict_subtype_of(t, candidate)? {
                all = false;
                break;
            }
        }
        if all {
            return Ok(candidate);
        }
        let mut fallback = types[0];
        for &t in &types[1..] {
            if self.is_type_subtype_of(fallback, t)? {
                fallback = t;
            }
        }
        Ok(fallback)
    }

    /// tsc-port: literalTypesWithSameBaseType @6.0.3
    /// tsc-hash: 64a3b81252aff06adb46f09200c9ee8fe4c9ed322791a89307acaa682bd387db
    /// tsc-span: _tsc.js:67634-67646
    fn literal_types_with_same_base_type(&mut self, types: &[TypeId]) -> CheckResult<bool> {
        let mut common_base_type: Option<TypeId> = None;
        for &t in types {
            if self.tables.flags_of(t).intersects(TypeFlags::NEVER) {
                continue;
            }
            let base_type = self.get_base_type_of_literal_type(t)?;
            let common = *common_base_type.get_or_insert(base_type);
            if base_type == t || base_type != common {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// tsc-port: getCombinedTypeFlags @6.0.3
    /// tsc-hash: 024c9921958776863a186687a3e96eea4b3f31b0e0bae5ea5754b1f5a0b29ebc
    /// tsc-span: _tsc.js:67647-67649
    fn get_combined_type_flags(&self, types: &[TypeId]) -> i32 {
        let mut flags = 0i32;
        for &t in types {
            if self.tables.flags_of(t).intersects(TypeFlags::UNION) {
                if let TypeData::Union { types: members, .. } = self.tables.type_of(t).data {
                    flags |= self.get_combined_type_flags(self.tables.list(members));
                    continue;
                }
            }
            flags |= self.tables.flags_of(t).bits();
        }
        flags
    }

    /// tsc-port: getCommonSubtype @6.0.3
    /// tsc-hash: 639fa26669d4d46366e1fdcb6936be42a2ae38844510987464c7d23df3558f3f
    /// tsc-span: _tsc.js:67662-67664
    ///
    /// reduceLeft over the Subtype relation (M3 4.8) — first element
    /// seeds; ties keep the earlier element (strict `?:` on the later
    /// one winning only when it IS a subtype).
    pub(crate) fn get_common_subtype(&mut self, types: &[TypeId]) -> CheckResult<TypeId> {
        self.order_guard.note(
            crate::order_guard::OrderReason::REPRESENTATIVE,
            types.iter().copied(),
        );
        let mut candidate = types[0];
        for &t in &types[1..] {
            if self.is_type_subtype_of(t, candidate)? {
                candidate = t;
            }
        }
        Ok(candidate)
    }

    /// tsc-port: getNullableType @6.0.3
    /// tsc-hash: e51ab12c29ed98598d2d368c3bd905b09fb8e31de0a718389a894ad5d7677537
    /// tsc-span: _tsc.js:67848-67851
    pub(crate) fn get_nullable_type(&mut self, ty: TypeId, flags: i32) -> TypeId {
        let missing = flags
            & !self.tables.flags_of(ty).bits()
            & (TypeFlags::UNDEFINED.bits() | TypeFlags::NULL.bits());
        if missing == 0 {
            return ty;
        }
        let undefined = self.tables.intrinsics.undefined;
        let null = self.tables.intrinsics.null;
        let members: Vec<TypeId> = if missing == TypeFlags::UNDEFINED.bits() {
            vec![ty, undefined]
        } else if missing == TypeFlags::NULL.bits() {
            vec![ty, null]
        } else {
            vec![ty, undefined, null]
        };
        let ctx = crate::type_order::order_ctx!(self);
        self.tables
            .get_union_type(ctx.order(), &members, UnionReduction::Literal)
    }

    /// tsc-port: extractRedundantTemplateLiterals @6.0.3
    /// tsc-hash: f65b255378da2d54bbb8d9ac96a51ec943346908d958d385961ee52c9d563b1c
    /// tsc-span: _tsc.js:61714-61731
    ///
    /// Returns true when the intersection collapses to never (a
    /// pattern-literal template with no matching string literal).
    /// StringMapping members flow through the same subtype/pattern
    /// tests since 5.2.
    pub fn extract_redundant_template_literals(
        &mut self,
        types: &mut Vec<TypeId>,
    ) -> CheckResult<bool> {
        let literals: Vec<TypeId> = types
            .iter()
            .copied()
            .filter(|&t| {
                self.tables
                    .flags_of(t)
                    .intersects(TypeFlags::STRING_LITERAL)
            })
            .collect();
        let mut i = types.len();
        while i > 0 {
            i -= 1;
            let t = types[i];
            if !self.tables.flags_of(t).intersects(TypeFlags::from_bits(
                TypeFlags::TEMPLATE_LITERAL.bits() | TypeFlags::STRING_MAPPING.bits(),
            )) {
                continue;
            }
            for &literal in &literals {
                if self.is_type_subtype_of(literal, t)? {
                    types.remove(i);
                    break;
                } else if self.tables.is_pattern_literal_type(t) {
                    // tsc bails on the FIRST non-matching literal when
                    // the template is a pattern literal (61727-61728).
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
#[path = "../tests/unit/unions/tests.rs"]
mod tests;
