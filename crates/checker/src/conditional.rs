//! Conditional/substitution resolution and lazy arm accessors.

use tsc_binder::SymbolId;
use tsc_diagnostics::gen as diagnostics;
use tsc_syntax::{NodeData, NodeId, SyntaxKind};
use tsc_types::{
    ConditionalRootId, InferenceFlags, InferencePriority, IntersectionFlags, TypeData, TypeFlags,
    TypeId, UnionReduction,
};

use crate::state::{CheckResult, CheckerState};

impl<'a> CheckerState<'a> {
    /// tsc-port: getNoInferType @6.0.3
    /// tsc-hash: 1dfcae3e626dbcf419c9b26d662b6fa4d15c0efb6f1eaacd87b06b85d14a04dd
    /// tsc-span: _tsc.js:60421-60423
    pub(crate) fn get_no_infer_type(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if self.is_no_infer_target_type(ty)? {
            Ok(self
                .tables
                .get_or_create_substitution_type(ty, self.tables.intrinsics.unknown))
        } else {
            Ok(ty)
        }
    }

    /// tsc-port: isNoInferTargetType @6.0.3
    /// tsc-hash: 466180cf407380cd069742ed83680cbd4e7335791a8b76318d0f4369bdf42d84
    /// tsc-span: _tsc.js:60424-60426
    fn is_no_infer_target_type(&mut self, ty: TypeId) -> CheckResult<bool> {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(tsc_types::TypeFlags::UNION_OR_INTERSECTION) {
            let members: Vec<TypeId> = match &self.tables.type_of(ty).data {
                TypeData::Union { types, .. } | TypeData::Intersection { types } => {
                    self.tables.list(*types).to_vec()
                }
                _ => unreachable!("union/intersection flag implies member data"),
            };
            for member in members {
                if self.is_no_infer_target_type(member)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if flags.intersects(tsc_types::TypeFlags::SUBSTITUTION) {
            if self.tables.is_no_infer_type(ty) {
                return Ok(false);
            }
            let TypeData::Substitution(data) = self.tables.type_of(ty).data else {
                unreachable!("Substitution flag implies substitution data");
            };
            return self.is_no_infer_target_type(data.base_type);
        }
        if flags.intersects(tsc_types::TypeFlags::OBJECT) {
            return Ok(!self.is_empty_anonymous_object_type(ty)?);
        }
        Ok(flags.intersects(tsc_types::TypeFlags::INSTANTIABLE)
            && !self.tables.is_pattern_literal_type(ty))
    }

    /// tsc-port: isSimpleTupleType @6.0.3
    /// tsc-hash: 016f0b673361ee9d1979e1e801cb3c648e9b4ffc677c5eb72f0bb3e4ff94f1c9
    /// tsc-span: _tsc.js:62640-62642
    fn is_simple_tuple_type_node(&self, node: NodeId) -> bool {
        let node = self.skip_type_parentheses(node);
        let Some(data) = self.record_of(node).as_tuple_type() else {
            return false;
        };
        let elements = self.nodes_of(data.elements);
        !elements.is_empty()
            && !elements.iter().any(|&element| match self.kind_of(element) {
                SyntaxKind::OptionalType | SyntaxKind::RestType => true,
                SyntaxKind::NamedTupleMember => {
                    let Some(data) = self.record_of(element).as_named_tuple_member() else {
                        unreachable!("NamedTupleMember kind implies payload");
                    };
                    data.question_token.is_some() || data.dot_dot_dot_token.is_some()
                }
                _ => false,
            })
    }

    fn skip_type_parentheses(&self, node: NodeId) -> NodeId {
        let mut node = node;
        while let Some(data) = self.record_of(node).as_parenthesized_type() {
            let Some(inner) = data.r#type else {
                break;
            };
            node = inner;
        }
        node
    }

    /// tsc-port: isDeferredType @6.0.3
    /// tsc-hash: d10ada7ef2807c62198b24164c0e9e667afb80a7b56457ad39e0f9c93faf717c
    /// tsc-span: _tsc.js:62643-62645
    fn is_deferred_conditional_type(
        &mut self,
        ty: TypeId,
        check_tuples: bool,
    ) -> CheckResult<bool> {
        if self.is_generic_type(ty)? {
            return Ok(true);
        }
        if check_tuples && self.tables.is_tuple_type(ty) {
            let arguments = self.get_type_argument_list(ty)?;
            let mut arguments = self.tables.cursor(arguments);
            while let Some(element) = arguments.next(&self.tables) {
                if self.is_generic_type(element)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// tsc-port: getConditionalType @6.0.3
    /// tsc-hash: d44ace02934af8e88ac3c8ff742291cb3411a2d6c71b3c2a1069501a097c943e
    /// tsc-span: _tsc.js:62646-62746
    pub(crate) fn get_conditional_type(
        &mut self,
        root: ConditionalRootId,
        mapper: Option<tsc_types::MapperId>,
        for_constraint: bool,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<TypeId> {
        let scope = self.inference_scope_start();
        let result = self.get_conditional_type_worker(
            root,
            mapper,
            for_constraint,
            alias_symbol,
            alias_type_arguments,
        );
        self.finish_inference_scope(scope);
        result
    }

    fn get_conditional_type_worker(
        &mut self,
        mut root: ConditionalRootId,
        mut mapper: Option<tsc_types::MapperId>,
        for_constraint: bool,
        mut alias_symbol: Option<SymbolId>,
        mut alias_type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<TypeId> {
        self.profile_ops[crate::line_profile::OP_CONDITIONAL] += 1;
        let mut extra_types = Vec::new();
        let mut tail_count = 0usize;
        loop {
            if tail_count == 1_000 {
                self.error_at(
                    self.current_node,
                    &diagnostics::Type_instantiation_is_excessively_deep_and_possibly_infinite,
                    &[],
                );
                return Ok(self.tables.intrinsics.error);
            }

            let root_data = self.tables.conditional_root(root);
            let (root_check_type, root_extends_type, root_node, root_alias_symbol) = (
                root_data.check_type,
                root_data.extends_type,
                root_data.node,
                root_data.alias_symbol,
            );
            let actual_check_type = self.get_actual_type_variable(root_check_type)?;
            let check_type = self.instantiate_type(actual_check_type, mapper)?;
            let extends_type = self.instantiate_type(root_extends_type, mapper)?;
            if check_type == self.tables.intrinsics.error
                || extends_type == self.tables.intrinsics.error
            {
                return Ok(self.tables.intrinsics.error);
            }
            if check_type == self.tables.intrinsics.wildcard
                || extends_type == self.tables.intrinsics.wildcard
            {
                return Ok(self.tables.intrinsics.wildcard);
            }

            let Some(node) = self.record_of(NodeId::new(root_node)).as_conditional_type() else {
                unreachable!("conditional root points at a ConditionalType node");
            };
            let check_node = node
                .check_type
                .expect("parser invariant: ConditionalType check_type always parsed");
            let extends_node = node
                .extends_type
                .expect("parser invariant: ConditionalType extends_type always parsed");
            let simple_check = self.is_simple_tuple_type_node(check_node);
            let simple_extends = self.is_simple_tuple_type_node(extends_node);
            let check_tuples = simple_check
                && simple_extends
                && match (
                    self.data_of(self.skip_type_parentheses(check_node)),
                    self.data_of(self.skip_type_parentheses(extends_node)),
                ) {
                    (NodeData::TupleType(left), NodeData::TupleType(right)) => {
                        self.nodes_of(left.elements).len() == self.nodes_of(right.elements).len()
                    }
                    _ => false,
                };
            let check_type_deferred =
                self.is_deferred_conditional_type(check_type, check_tuples)?;

            let mut combined_mapper = None;
            if !self
                .tables
                .conditional_root(root)
                .infer_type_parameters
                .is_empty()
            {
                let infer_parameters = tsc_types::tables::TypeListCopy::new(
                    &self.tables.conditional_root(root).infer_type_parameters,
                );
                let context = self.create_inference_context(
                    &infer_parameters,
                    None,
                    InferenceFlags::NONE,
                    None,
                );
                if let Some(outer_mapper) = mapper {
                    let non_fixing = self.inference_non_fixing_mapper(context);
                    let combined = self.combine_type_mappers(Some(non_fixing), outer_mapper);
                    self.inference_context_mut(context).non_fixing_mapper = Some(combined);
                    self.retain_context_mapper(context, Some(combined));
                }
                if !check_type_deferred {
                    let inferences = self.inference_context(context).inferences.clone();
                    self.infer_types(
                        &inferences,
                        check_type,
                        extends_type,
                        InferencePriority::NO_CONSTRAINTS | InferencePriority::ALWAYS_STRICT,
                        false,
                    )?;
                }
                let inference_mapper = self.inference_mapper(context);
                combined_mapper = Some(match mapper {
                    Some(outer_mapper) => {
                        self.combine_type_mappers(Some(inference_mapper), outer_mapper)
                    }
                    None => inference_mapper,
                });
            }

            let inferred_extends_type = match combined_mapper {
                Some(combined_mapper) => {
                    self.instantiate_type(root_extends_type, Some(combined_mapper))?
                }
                None => extends_type,
            };
            if !check_type_deferred
                && !self.is_deferred_conditional_type(inferred_extends_type, check_tuples)?
            {
                let inferred_flags = self.tables.flags_of(inferred_extends_type);
                let check_flags = self.tables.flags_of(check_type);
                // The permissive and restrictive instantiations are made
                // only where tsc's `&&`/`||` reach them: an `unknown` or
                // `any` extends type instantiates nothing, however deep the
                // check type is.
                if !inferred_flags.intersects(TypeFlags::ANY_OR_UNKNOWN)
                    && (check_flags.intersects(TypeFlags::ANY) || {
                        let permissive_check = self.get_permissive_instantiation(check_type)?;
                        let permissive_extends =
                            self.get_permissive_instantiation(inferred_extends_type)?;
                        !self.is_type_assignable_to(permissive_check, permissive_extends)?
                    })
                {
                    let include_true_type = check_flags.intersects(TypeFlags::ANY)
                        || (for_constraint && !inferred_flags.intersects(TypeFlags::NEVER) && {
                            let permissive_extends =
                                self.get_permissive_instantiation(inferred_extends_type)?;
                            let mut some_assignable = false;
                            let mut member_cursor = self.union_members_or_self(permissive_extends);
                            while let Some(member) = member_cursor.next(&self.tables) {
                                let permissive_check =
                                    self.get_permissive_instantiation(check_type)?;
                                if self.is_type_assignable_to(member, permissive_check)? {
                                    some_assignable = true;
                                    break;
                                }
                            }
                            some_assignable
                        });
                    if include_true_type {
                        let true_node = node
                            .true_type
                            .expect("parser invariant: ConditionalType true_type always parsed");
                        let true_type = self.get_type_from_type_node(true_node)?;
                        extra_types
                            .push(self.instantiate_type(true_type, combined_mapper.or(mapper))?);
                    }

                    let false_node = node
                        .false_type
                        .expect("parser invariant: ConditionalType false_type always parsed");
                    let false_type = self.get_type_from_type_node(false_node)?;
                    if let TypeData::Conditional(false_data) = self.tables.type_of(false_type).data
                    {
                        let false_data = *self.tables.conditional_data(false_data);
                        let new_root = self.tables.conditional_root(false_data.root);
                        if self.parent_of(NodeId::new(new_root.node))
                            == Some(NodeId::new(root_node))
                            && (!new_root.is_distributive || new_root.check_type == root_check_type)
                        {
                            root = false_data.root;
                            continue;
                        }
                        if let Some((new_root_id, new_mapper)) =
                            self.conditional_tail_recurse(false_type, mapper)?
                        {
                            root = new_root_id;
                            mapper = Some(new_mapper);
                            alias_symbol = None;
                            alias_type_arguments = None;
                            if self.tables.conditional_root(root).alias_symbol.is_some() {
                                tail_count += 1;
                            }
                            continue;
                        }
                    }
                    let result = self.instantiate_type(false_type, mapper)?;
                    return if extra_types.is_empty() {
                        Ok(result)
                    } else {
                        extra_types.push(result);
                        self.get_union_type_ex(&extra_types, UnionReduction::Literal)
                    };
                }

                if inferred_flags.intersects(TypeFlags::ANY_OR_UNKNOWN) || {
                    let restrictive_check = self.get_restrictive_instantiation(check_type)?;
                    let restrictive_extends =
                        self.get_restrictive_instantiation(inferred_extends_type)?;
                    self.is_type_assignable_to(restrictive_check, restrictive_extends)?
                } {
                    let true_node = node
                        .true_type
                        .expect("parser invariant: ConditionalType true_type always parsed");
                    let true_type = self.get_type_from_type_node(true_node)?;
                    let true_mapper = combined_mapper.or(mapper);
                    if let Some((new_root_id, new_mapper)) =
                        self.conditional_tail_recurse(true_type, true_mapper)?
                    {
                        root = new_root_id;
                        mapper = Some(new_mapper);
                        alias_symbol = None;
                        alias_type_arguments = None;
                        if self.tables.conditional_root(root).alias_symbol.is_some() {
                            tail_count += 1;
                        }
                        continue;
                    }
                    let result = self.instantiate_type(true_type, true_mapper)?;
                    return if extra_types.is_empty() {
                        Ok(result)
                    } else {
                        extra_types.push(result);
                        self.get_union_type_ex(&extra_types, UnionReduction::Literal)
                    };
                }
            }

            let result_alias_symbol = alias_symbol.or(root_alias_symbol);
            let result_alias_arguments = if alias_symbol.is_some() {
                alias_type_arguments.map(<[TypeId]>::to_vec)
            } else {
                let arguments = self
                    .tables
                    .conditional_root(root)
                    .alias_type_arguments
                    .as_deref()
                    .map(tsc_types::tables::TypeListCopy::new);
                match arguments.as_deref() {
                    Some(arguments) => match mapper {
                        Some(mapper) => Some(self.instantiate_types(arguments, mapper)?),
                        None => Some(arguments.to_vec()),
                    },
                    None => None,
                }
            };
            let result_check_type = self.instantiate_type(root_check_type, mapper)?;
            let result_extends_type = self.instantiate_type(root_extends_type, mapper)?;
            self.retain_inference_mapper(mapper);
            self.retain_inference_mapper(combined_mapper);
            let result = self.tables.create_conditional_type(
                tsc_types::ConditionalTypeData {
                    root,
                    check_type: result_check_type,
                    extends_type: result_extends_type,
                    mapper,
                    combined_mapper,
                },
                result_alias_symbol,
                result_alias_arguments.as_deref(),
            );
            return if extra_types.is_empty() {
                Ok(result)
            } else {
                extra_types.push(result);
                self.get_union_type_ex(&extra_types, UnionReduction::Literal)
            };
        }
    }

    // The outer parameter list is immutable. Keep one or two ids on this
    // frame across recursive mapping and only borrow a scratch vector for
    // longer lists. The callers supply their own mapper operation and both
    // apply it from left to right, including on the tail-recursive path.
    fn with_mapped_conditional_parameters<R>(
        &mut self,
        root: ConditionalRootId,
        mut map: impl FnMut(&mut Self, TypeId) -> CheckResult<TypeId>,
        use_arguments: impl FnOnce(&mut Self, &[TypeId]) -> CheckResult<R>,
    ) -> CheckResult<R> {
        let parameters = self
            .tables
            .conditional_root(root)
            .outer_type_parameters
            .as_deref()
            .expect("checked by caller");
        match *parameters {
            [] => use_arguments(self, &[]),
            [a] => {
                let mapped = map(self, a)?;
                use_arguments(self, &[mapped])
            }
            [a, b] => {
                let mapped = [map(self, a)?, map(self, b)?];
                use_arguments(self, &mapped)
            }
            _ => {
                let count = parameters.len();
                self.with_instantiation_type_list(|state, result| {
                    result.reserve(count);
                    for i in 0..count {
                        let parameter = state
                            .tables
                            .conditional_root(root)
                            .outer_type_parameters
                            .as_deref()
                            .expect("parameters counted above")[i];
                        result.push(map(state, parameter)?);
                    }
                    use_arguments(state, result)
                })
            }
        }
    }

    fn conditional_tail_recurse(
        &mut self,
        new_type: TypeId,
        new_mapper: Option<tsc_types::MapperId>,
    ) -> CheckResult<Option<(ConditionalRootId, tsc_types::MapperId)>> {
        let Some(new_mapper) = new_mapper else {
            return Ok(None);
        };
        let TypeData::Conditional(data) = self.tables.type_of(new_type).data else {
            return Ok(None);
        };
        let data = *self.tables.conditional_data(data);
        let new_root = self.tables.conditional_root(data.root);
        let (root_check_type, root_is_distributive) =
            (new_root.check_type, new_root.is_distributive);
        if new_root.outer_type_parameters.is_none() {
            return Ok(None);
        }
        let type_parameter_mapper = self.combine_type_mappers(data.mapper, new_mapper);
        self.with_mapped_conditional_parameters(
            data.root,
            |state, parameter| state.get_mapped_type(parameter, type_parameter_mapper),
            |state, type_arguments| {
                let new_root_mapper =
                    state.create_conditional_mapper(data.root, type_arguments, None);
                let new_check_type = if root_is_distributive {
                    Some(state.get_mapped_type(root_check_type, new_root_mapper)?)
                } else {
                    None
                };
                if new_check_type.is_none()
                    || new_check_type == Some(root_check_type)
                    || !state
                        .tables
                        .flags_of(new_check_type.expect("checked above"))
                        .intersects(TypeFlags::UNION | TypeFlags::NEVER)
                {
                    Ok(Some((data.root, new_root_mapper)))
                } else {
                    Ok(None)
                }
            },
        )
    }

    /// tsc-port: isDistributionDependent @6.0.3
    /// tsc-hash: 38b54dec45a443bed1c4b247799bfb22ee1bf1c9cd5d680c5f332ab644609e5b
    /// tsc-span: _tsc.js:62767-62769
    pub(crate) fn is_distribution_dependent(
        &mut self,
        root: ConditionalRootId,
    ) -> CheckResult<bool> {
        let root = self.tables.conditional_root(root);
        let (root_node, root_check_type, root_is_distributive) =
            (root.node, root.check_type, root.is_distributive);
        if !root_is_distributive {
            return Ok(false);
        }
        let Some(node) = self.record_of(NodeId::new(root_node)).as_conditional_type() else {
            unreachable!("conditional root points at a ConditionalType node");
        };
        let true_node = node
            .true_type
            .expect("parser invariant: ConditionalType true_type always parsed");
        let false_node = node
            .false_type
            .expect("parser invariant: ConditionalType false_type always parsed");
        Ok(
            self.is_type_parameter_possibly_referenced(root_check_type, true_node)?
                || self.is_type_parameter_possibly_referenced(root_check_type, false_node)?,
        )
    }

    /// tsc-port: getConditionalTypeInstantiation @6.0.3
    /// tsc-hash: 55399529c46ef1b785efaaa0c9f2c3ee27201ee5d2596a6682dc37049dd61f4e
    /// tsc-span: _tsc.js:63658-63674
    pub(crate) fn get_conditional_type_instantiation(
        &mut self,
        ty: TypeId,
        first_mapper: Option<tsc_types::MapperId>,
        mapper: tsc_types::MapperId,
        for_constraint: bool,
        alias_symbol: Option<SymbolId>,
        alias_type_arguments: Option<&[TypeId]>,
    ) -> CheckResult<TypeId> {
        let TypeData::Conditional(data) = self.tables.type_of(ty).data else {
            unreachable!("Conditional flag implies conditional data");
        };
        let data = *self.tables.conditional_data(data);
        let root = self.tables.conditional_root(data.root);
        let (root_check_type, root_is_distributive) = (root.check_type, root.is_distributive);
        if root.outer_type_parameters.is_none() {
            return Ok(ty);
        }
        self.with_mapped_conditional_parameters(
            data.root,
            |state, parameter| state.map_conditional_parameter(parameter, first_mapper, mapper),
            |state, type_arguments| {
                // tsc's "C" prefix, getTypeListId and getAliasId as one value.
                let key = state.tables.instantiation_key(
                    type_arguments,
                    alias_symbol,
                    alias_type_arguments,
                    false,
                );
                if let Some(cached) =
                    state
                        .links
                        .conditional_instantiation(data.root, for_constraint, key)
                {
                    return Ok(cached);
                }

                let new_mapper =
                    state.create_conditional_mapper(data.root, type_arguments, Some(key.arguments));
                let distribution_type = if root_is_distributive {
                    let mapped = state.get_mapped_type(root_check_type, new_mapper)?;
                    Some(state.get_reduced_type(mapped)?)
                } else {
                    None
                };
                let result = if let Some(distribution_type) =
                    distribution_type.filter(|&distribution| {
                        distribution != root_check_type
                            && state
                                .tables
                                .flags_of(distribution)
                                .intersects(TypeFlags::UNION | TypeFlags::NEVER)
                    }) {
                    state.map_type_with_alias(
                        distribution_type,
                        &mut |state, member| {
                            let member_mapper = state.prepend_type_mapping(
                                root_check_type,
                                member,
                                Some(new_mapper),
                            );
                            state.get_conditional_type(
                                data.root,
                                Some(member_mapper),
                                for_constraint,
                                None,
                                None,
                            )
                        },
                        alias_symbol,
                        alias_type_arguments,
                    )?
                } else {
                    state.get_conditional_type(
                        data.root,
                        Some(new_mapper),
                        for_constraint,
                        alias_symbol,
                        alias_type_arguments,
                    )?
                };
                state.links.set_conditional_instantiation(
                    state.speculation_depth,
                    data.root,
                    for_constraint,
                    key,
                    result,
                );
                Ok(result)
            },
        )
    }

    /// tsc-port: getDefaultConstraintOfConditionalType @6.0.3
    /// tsc-hash: 8f751462d98ed604349f64f9e1f7e58e7236b17625eb01e9f4a310efbe603225
    /// tsc-span: _tsc.js:58826-58833
    pub(crate) fn get_default_constraint_of_conditional_type(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<TypeId> {
        if let Some(cached) = self
            .links
            .type_cold()
            .conditional_default_constraint
            .resolved(ty)
        {
            return Ok(cached);
        }
        let true_constraint = self.get_inferred_true_type_from_conditional_type(ty)?;
        let false_constraint = self.get_false_type_from_conditional_type(ty)?;
        let resolved = if self
            .tables
            .flags_of(true_constraint)
            .intersects(TypeFlags::ANY)
        {
            false_constraint
        } else if self
            .tables
            .flags_of(false_constraint)
            .intersects(TypeFlags::ANY)
        {
            true_constraint
        } else {
            self.get_union_type_ex(
                &[true_constraint, false_constraint],
                UnionReduction::Literal,
            )?
        };
        self.links
            .set_conditional_default_constraint(self.speculation_depth, ty, resolved);
        Ok(resolved)
    }

    /// tsc-port: getConstraintOfDistributiveConditionalType @6.0.3
    /// tsc-hash: 21f63be335d12237aca227b40fc03156a1a788547fb8c8f22f2721d9d2f8a697
    /// tsc-span: _tsc.js:58834-58860
    pub(crate) fn get_constraint_of_distributive_conditional_type(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        if let Some(cached) = self
            .links
            .type_cold()
            .conditional_constraint_of_distributive
            .get(ty)
            .resolved()
        {
            return Ok(cached);
        }
        let TypeData::Conditional(data) = self.tables.type_of(ty).data else {
            unreachable!("Conditional flag implies conditional data");
        };
        let data = *self.tables.conditional_data(data);
        let root = self.tables.conditional_root(data.root);
        let (root_check_type, root_is_distributive) = (root.check_type, root.is_distributive);
        let already_restrictive = self
            .links
            .type_cold()
            .restrictive_instantiation
            .resolved(ty)
            == Some(ty);
        if root_is_distributive && !already_restrictive {
            let simplified = self.get_simplified_type(data.check_type, /*writing*/ false)?;
            let constraint = if simplified == data.check_type {
                self.get_constraint_of_type(simplified)?
            } else {
                Some(simplified)
            };
            if let Some(constraint) = constraint.filter(|&constraint| constraint != data.check_type)
            {
                let mapper = self.prepend_type_mapping(root_check_type, constraint, data.mapper);
                let instantiated = self.get_conditional_type_instantiation(
                    ty, None, mapper, /*for_constraint*/ true, None, None,
                )?;
                if !self
                    .tables
                    .flags_of(instantiated)
                    .intersects(TypeFlags::NEVER)
                {
                    self.links.set_conditional_constraint_of_distributive(
                        self.speculation_depth,
                        ty,
                        Some(instantiated),
                    );
                    return Ok(Some(instantiated));
                }
            }
        }
        self.links
            .set_conditional_constraint_of_distributive(self.speculation_depth, ty, None);
        Ok(None)
    }

    /// tsc-port: getConstraintFromConditionalType @6.0.3
    /// tsc-hash: 76287e46a746ef44269b09bd11a2a17b46045cdb05315b9785e6fb4a8c2fe304
    /// tsc-span: _tsc.js:58861-58863
    pub(crate) fn get_constraint_from_conditional_type(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<TypeId> {
        match self.get_constraint_of_distributive_conditional_type(ty)? {
            Some(constraint) => Ok(constraint),
            None => self.get_default_constraint_of_conditional_type(ty),
        }
    }

    /// tsc-port: getConstraintOfConditionalType @6.0.3
    /// tsc-hash: 06dcd01dedd19ddded51c31a501080357617a118295bb0cd22ebde5e6f66a69e
    /// tsc-span: _tsc.js:58864-58866
    pub(crate) fn get_constraint_of_conditional_type(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        if self.has_non_circular_base_constraint(ty)? {
            self.get_constraint_from_conditional_type(ty).map(Some)
        } else {
            Ok(None)
        }
    }

    /// tsc-port: getSimplifiedConditionalType @6.0.3
    /// tsc-hash: b9c105055fc1f31849a4d53368f0344bb12c3a15746ffdbcdb165d648a9e3c7f
    /// tsc-span: _tsc.js:62507-62526
    pub(crate) fn get_simplified_conditional_type(
        &mut self,
        ty: TypeId,
        writing: bool,
    ) -> CheckResult<TypeId> {
        let TypeData::Conditional(data) = self.tables.type_of(ty).data else {
            unreachable!("Conditional flag implies conditional data");
        };
        let data = *self.tables.conditional_data(data);
        let true_type = self.get_true_type_from_conditional_type(ty)?;
        let false_type = self.get_false_type_from_conditional_type(ty)?;
        if self
            .tables
            .flags_of(false_type)
            .intersects(TypeFlags::NEVER)
            && self.get_actual_type_variable(true_type)?
                == self.get_actual_type_variable(data.check_type)?
        {
            let check_flags = self.tables.flags_of(data.check_type);
            let restrictive_check = self.get_restrictive_instantiation(data.check_type)?;
            let restrictive_extends = self.get_restrictive_instantiation(data.extends_type)?;
            if check_flags.intersects(TypeFlags::ANY)
                || self.is_type_assignable_to(restrictive_check, restrictive_extends)?
            {
                return self.get_simplified_type(true_type, writing);
            }
            if self.is_intersection_empty(data.check_type, data.extends_type)? {
                return Ok(self.tables.intrinsics.never);
            }
        } else if self.tables.flags_of(true_type).intersects(TypeFlags::NEVER)
            && self.get_actual_type_variable(false_type)?
                == self.get_actual_type_variable(data.check_type)?
        {
            let check_flags = self.tables.flags_of(data.check_type);
            let restrictive_check = self.get_restrictive_instantiation(data.check_type)?;
            let restrictive_extends = self.get_restrictive_instantiation(data.extends_type)?;
            if !check_flags.intersects(TypeFlags::ANY)
                && self.is_type_assignable_to(restrictive_check, restrictive_extends)?
            {
                return Ok(self.tables.intrinsics.never);
            }
            if check_flags.intersects(TypeFlags::ANY)
                || self.is_intersection_empty(data.check_type, data.extends_type)?
            {
                return self.get_simplified_type(false_type, writing);
            }
        }
        Ok(ty)
    }

    /// tsc-port: isIntersectionEmpty @6.0.3
    /// tsc-hash: e2589e93386fafff767385da0f49b090b8021b31c0814151161039ae403160da
    /// tsc-span: _tsc.js:62533-62535
    fn is_intersection_empty(&mut self, left: TypeId, right: TypeId) -> CheckResult<bool> {
        let intersection = self.get_intersection_type(&[left, right], IntersectionFlags::NONE)?;
        let reduced = self.get_union_type_ex(
            &[intersection, self.tables.intrinsics.never],
            UnionReduction::Literal,
        )?;
        Ok(self.tables.flags_of(reduced).intersects(TypeFlags::NEVER))
    }

    /// A conditional type's resolved branches from the direct-mapped cache in
    /// front of their links (see [`ConditionalBranchSlot`]).
    #[inline]
    fn cached_conditional_branches(&self, ty: TypeId) -> ConditionalBranchSlot {
        let slot =
            self.conditional_branches[ty.position() as usize & (CONDITIONAL_BRANCH_SLOTS - 1)];
        if slot.ty == Some(ty) {
            slot
        } else {
            ConditionalBranchSlot::default()
        }
    }

    fn remember_conditional_branch(
        &mut self,
        ty: TypeId,
        true_type: Option<TypeId>,
        false_type: Option<TypeId>,
    ) {
        let slot =
            &mut self.conditional_branches[ty.position() as usize & (CONDITIONAL_BRANCH_SLOTS - 1)];
        if slot.ty != Some(ty) {
            *slot = ConditionalBranchSlot {
                ty: Some(ty),
                ..ConditionalBranchSlot::default()
            };
        }
        if true_type.is_some() {
            slot.true_type = true_type;
        }
        if false_type.is_some() {
            slot.false_type = false_type;
        }
    }

    /// tsc-port: getTrueTypeFromConditionalType @6.0.3
    /// tsc-hash: 3bc8c100391c728a2d646188cc6f497bfae8befb8364762df568410bdfbe630f
    /// tsc-span: _tsc.js:62746-62748
    pub(crate) fn get_true_type_from_conditional_type(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<TypeId> {
        if let Some(cached) = self.cached_conditional_branches(ty).true_type {
            return Ok(cached);
        }
        if let Some(cached) = self.links.type_cold().conditional_true_type.resolved(ty) {
            self.remember_conditional_branch(ty, Some(cached), None);
            return Ok(cached);
        }
        let TypeData::Conditional(data) = self.tables.type_of(ty).data else {
            unreachable!("Conditional flag implies conditional data");
        };
        let data = *self.tables.conditional_data(data);
        let root_node = NodeId::new(self.tables.conditional_root(data.root).node);
        let Some(node) = self.record_of(root_node).as_conditional_type() else {
            unreachable!("conditional root points at a ConditionalType node");
        };
        let true_node = node
            .true_type
            .expect("parser invariant: ConditionalType true_type always parsed");
        let written = self.get_type_from_type_node(true_node)?;
        let resolved = self.instantiate_type(written, data.mapper)?;
        self.links
            .set_conditional_true_type(self.speculation_depth, ty, resolved);
        self.remember_conditional_branch(ty, Some(resolved), None);
        Ok(resolved)
    }

    /// tsc-port: getFalseTypeFromConditionalType @6.0.3
    /// tsc-hash: 8317b2419a9d7338fab82d1a4e84abde8a11b8f4258f4a8ae01bae40c90d6c3e
    /// tsc-span: _tsc.js:62749-62751
    pub(crate) fn get_false_type_from_conditional_type(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<TypeId> {
        if let Some(cached) = self.cached_conditional_branches(ty).false_type {
            return Ok(cached);
        }
        if let Some(cached) = self.links.type_cold().conditional_false_type.resolved(ty) {
            self.remember_conditional_branch(ty, None, Some(cached));
            return Ok(cached);
        }
        let TypeData::Conditional(data) = self.tables.type_of(ty).data else {
            unreachable!("Conditional flag implies conditional data");
        };
        let data = *self.tables.conditional_data(data);
        let root_node = NodeId::new(self.tables.conditional_root(data.root).node);
        let Some(node) = self.record_of(root_node).as_conditional_type() else {
            unreachable!("conditional root points at a ConditionalType node");
        };
        let false_node = node
            .false_type
            .expect("parser invariant: ConditionalType false_type always parsed");
        let written = self.get_type_from_type_node(false_node)?;
        let resolved = self.instantiate_type(written, data.mapper)?;
        self.links
            .set_conditional_false_type(self.speculation_depth, ty, resolved);
        self.remember_conditional_branch(ty, None, Some(resolved));
        Ok(resolved)
    }

    /// tsc-port: getInferredTrueTypeFromConditionalType @6.0.3
    /// tsc-hash: 07b0e79843a8500a14e00f338f3f8a1079db186fad242ed9d1997c2908f74cb5
    /// tsc-span: _tsc.js:62752-62754
    pub fn get_inferred_true_type_from_conditional_type(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<TypeId> {
        if let Some(cached) = self
            .links
            .type_cold()
            .conditional_inferred_true_type
            .resolved(ty)
        {
            return Ok(cached);
        }
        let TypeData::Conditional(data) = self.tables.type_of(ty).data else {
            unreachable!("Conditional flag implies conditional data");
        };
        let data = *self.tables.conditional_data(data);
        let resolved = if let Some(mapper) = data.combined_mapper {
            let root_node = NodeId::new(self.tables.conditional_root(data.root).node);
            let Some(node) = self.record_of(root_node).as_conditional_type() else {
                unreachable!("conditional root points at a ConditionalType node");
            };
            let true_node = node
                .true_type
                .expect("parser invariant: ConditionalType true_type always parsed");
            let written = self.get_type_from_type_node(true_node)?;
            self.instantiate_type(written, Some(mapper))?
        } else {
            self.get_true_type_from_conditional_type(ty)?
        };
        self.links
            .set_conditional_inferred_true_type(self.speculation_depth, ty, resolved);
        Ok(resolved)
    }

    /// tsc-port: getSubstitutionIntersection @6.0.3
    /// tsc-hash: 5bddb04660c7780c154c4dc8330df3a5cd62e27322c28dc4bb5c56b75f01162d
    /// tsc-span: _tsc.js:60446-60448
    pub(crate) fn get_substitution_intersection(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        let TypeData::Substitution(data) = self.tables.type_of(ty).data else {
            unreachable!("Substitution flag implies substitution data");
        };
        if self.tables.is_no_infer_type(ty) {
            Ok(data.base_type)
        } else {
            self.get_intersection_type(&[data.constraint, data.base_type], IntersectionFlags::NONE)
        }
    }
}

#[cfg(test)]
#[path = "../tests/unit/conditional/tests.rs"]
mod tests;

/// Slots of the conditional-branch cache: a power of two (12 bytes each).
pub(crate) const CONDITIONAL_BRANCH_SLOTS: usize = 4096;

/// One slot of the direct-mapped cache in front of a checker's conditional
/// branch links (`getTrueTypeFromConditionalType` /
/// `getFalseTypeFromConditionalType`). A branch is written once and never
/// rolled back (the setters ignore speculation), so a slot holding a type's
/// resolved branch answers exactly as the links do; a slot taken by another
/// type falls through to them. Inference's matching probes read the branches
/// of the same few conditional types millions of times (VS Code: 14.5 M
/// reads, 96% in one file); tsgo reads them from the type's own fields.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ConditionalBranchSlot {
    pub(crate) ty: Option<TypeId>,
    pub(crate) true_type: Option<TypeId>,
    pub(crate) false_type: Option<TypeId>,
}

#[cfg(test)]
#[path = "../tests/unit/conditional/branch_cache_tests.rs"]
mod branch_cache_tests;
