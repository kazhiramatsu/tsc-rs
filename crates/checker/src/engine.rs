//! The relation engine core (m3-types-relations-steps.md stage 4.5,
//! checker-key-functions §1.1-§1.3).
//!
//! Every relation function returns `state::CheckResult<Ternary>`: a
//! CheckAbort is never cached or converted into a verdict.
//!
//! Boolean callers use tsc's reportErrors=false face. Diagnostic
//! callers enter a reporting relation frame directly, preserving
//! errorInfo, incompatibleStack, per-level normalization, and head
//! suppression without first publishing a boolean probe's cache
//! entries. excess_properties_worker also exposes the head-site
//! reporting adapter needed to retain tsc's final source location for
//! object-literal and JSX diagnostics.

use std::rc::Rc;

use rustc_hash::FxHashSet as HashSet;

use tsc_diagnostics::{
    gen as diagnostics, Diagnostic, DiagnosticMessage, JsString, MessageChain, RelatedInfo,
};
use tsc_types::{
    ConditionalRootId, EscapedName, ExpandingFlags, IntersectionState, ObjectFlags, RecursionFlags,
    RelationComparisonResult, SymbolFlags, Ternary, TypeData, TypeFlags, TypeId, TypeListCopy,
    UnionReduction,
};

use tsc_syntax::NodeId;

use crate::evaluate::EvalValue;
use crate::relate::{CanonicalRelationKey, EnumRelationError, EnumRelationOutcome, RelationKind};
use crate::state::{CheckResult, CheckerState};
use tsc_binder::NameKey;
use tsc_types::perf::{self, PerfCounter};

/// Variance comparisons can borrow filled arguments or revisit a stable list
/// ID after a recursive check grows the type tables.
pub(crate) trait RelationArguments: Copy {
    fn types<'a>(&'a self, tables: &'a tsc_types::TypeTables) -> &'a [TypeId];
}

impl RelationArguments for &[TypeId] {
    #[inline]
    fn types<'a>(&'a self, _tables: &'a tsc_types::TypeTables) -> &'a [TypeId] {
        self
    }
}

impl RelationArguments for tsc_types::TypeListId {
    #[inline]
    fn types<'a>(&'a self, tables: &'a tsc_types::TypeTables) -> &'a [TypeId] {
        tables.list(*self)
    }
}

fn enum_relation_value_text(value: &EvalValue) -> JsString {
    match value {
        EvalValue::Num(value) => tsc_types::js_number_to_string(*value).into(),
        EvalValue::Str(value) => {
            let mut quoted = JsString::from("\"");
            quoted.push_js(crate::merge::escape_double_quoted_symbol_name(value.as_js()).as_js());
            quoted.push('"');
            quoted
        }
    }
}

/// tsrs-native: bitflag composition for tsc's inline Ternary
/// arithmetic; there is no standalone tsc function.
pub(crate) fn ternary_and(left: Ternary, right: Ternary) -> Ternary {
    Ternary::from_bits(left.bits() & right.bits())
}

/// tsrs-native: Rust predicate for tsc's inline Ternary comparison.
pub(crate) fn is_false(result: Ternary) -> bool {
    result == Ternary::FALSE
}

/// tsrs-native: Rust predicate for tsc's inline Ternary truth test.
pub(crate) fn is_true(result: Ternary) -> bool {
    result.bits() != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiteralComparison {
    Unequal,
    EqualEnumMembers,
    Other,
}

#[inline]
fn exact_enum_member_pair(s: i32, t: i32) -> bool {
    const NUMBER: i32 = TypeFlags::ENUM_LITERAL.bits() | TypeFlags::NUMBER_LITERAL.bits();
    const STRING: i32 = TypeFlags::ENUM_LITERAL.bits() | TypeFlags::STRING_LITERAL.bits();
    s == t && matches!(s, NUMBER | STRING)
}

impl<'a> CheckerState<'a> {
    /// The boolean relation entries.
    /// tsc-port: isTypeAssignableTo @6.0.3
    /// tsc-hash: 4835b1b23e62b229e59b4a928dd4aa8d16ec671c0d71f250716bdd464b007c3b
    /// tsc-span: _tsc.js:63919-63921
    pub fn is_type_assignable_to(&mut self, source: TypeId, target: TypeId) -> CheckResult<bool> {
        self.is_type_related_to(source, target, RelationKind::Assignable)
    }

    /// tsc-port: isTypeComparableTo @6.0.3
    /// tsc-hash: 7c13d690978a6624137a3e70b740e15fa12889a761b7bb5a65d3d7775f0e8918
    /// tsc-span: _tsc.js:63925-63927
    pub fn is_type_comparable_to(&mut self, source: TypeId, target: TypeId) -> CheckResult<bool> {
        self.is_type_related_to(source, target, RelationKind::Comparable)
    }

    /// tsc-port: compareTypesIdentical @6.0.3
    /// tsc-hash: 7c4196c179ced7ce413c377112393d84081a4e6835ec31db3da27e82a5222567
    /// tsc-span: _tsc.js:63904-63906
    pub(crate) fn compare_types_identical(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Ternary> {
        Ok(
            if self.is_type_related_to(source, target, RelationKind::Identity)? {
                Ternary::TRUE
            } else {
                Ternary::FALSE
            },
        )
    }

    /// tsc-port: isTypeRelatedTo @6.0.3
    /// tsc-hash: d24d4e98079949fbb174096cb6dc8fa844f20def414250bc4e6da95157846086
    /// tsc-span: _tsc.js:64762-64803
    ///
    /// Occurrence 1 of 3 of the comparable reversed-simple rule
    /// (64773; the others live in isRelatedTo at 65150/65197).
    pub fn is_type_related_to(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
    ) -> CheckResult<bool> {
        // Identical inputs still compare equal after regularizing both.
        if source == target {
            return Ok(true);
        }
        let source = self.regular_relation_operand(source);
        let target = self.regular_relation_operand(target);
        if source == target {
            return Ok(true);
        }
        // Two value literals (string, number or bigint literal types, enum
        // members included) with different values relate in no direction
        // under any relation: every isSimpleTypeRelatedTo arm that relates
        // two of them needs equal values, and literals are neither objects
        // nor structured. Narrowing by equality asks this of every member
        // of a union (a SyntaxKind comparison: hundreds of enum members).
        match self.compare_value_literals(source, target) {
            LiteralComparison::Unequal => return Ok(false),
            LiteralComparison::EqualEnumMembers if relation != RelationKind::Identity => {
                if relation == RelationKind::Comparable {
                    if self.relate_equal_enum_members(target, source, None)? {
                        return Ok(true);
                    }
                    return self.is_simple_type_related_to(source, target, relation);
                }
                return self.relate_equal_enum_members(source, target, None);
            }
            _ => {}
        }
        if relation != RelationKind::Identity {
            if (relation == RelationKind::Comparable
                && !self.tables.flags_of(target).intersects(TypeFlags::NEVER)
                && self.is_simple_type_related_to(target, source, relation)?)
                || self.is_simple_type_related_to(source, target, relation)?
            {
                return Ok(true);
            }
            // For object -> primitive, isRelatedTo stops before normalization.
            // In this verdict-only call it just repeats the simple probes above
            // (including Comparable's reverse probe), without consulting or
            // populating the relation cache. Keep the profiler's visit count.
            if self.tables.flags_of(source) == TypeFlags::OBJECT
                && self
                    .tables
                    .flags_of(target)
                    .intersects(TypeFlags::PRIMITIVE)
            {
                self.count_relation_visit();
                return Ok(false);
            }
        } else if !(self.tables.flags_of(source) | self.tables.flags_of(target)).intersects(
            TypeFlags::from_bits(
                TypeFlags::UNION_OR_INTERSECTION.bits()
                    | TypeFlags::INDEXED_ACCESS.bits()
                    | TypeFlags::CONDITIONAL.bits()
                    | TypeFlags::SUBSTITUTION.bits(),
            ),
        ) {
            if self.tables.flags_of(source) != self.tables.flags_of(target) {
                return Ok(false);
            }
            if self
                .tables
                .flags_of(source)
                .intersects(TypeFlags::SINGLETON)
            {
                return Ok(true);
            }
        }
        if self.tables.flags_of(source).intersects(TypeFlags::OBJECT)
            && self.tables.flags_of(target).intersects(TypeFlags::OBJECT)
        {
            let key = self.canonical_relation_key(
                source,
                target,
                IntersectionState::NONE,
                relation,
                /*ignore_constraints*/ false,
            )?;
            perf::bump(PerfCounter::RelationLookups);
            if let Some(related) = self.relations.cache_mut(relation).probe_canonical(&key) {
                perf::bump(PerfCounter::RelationEntryFound);
                perf::bump(PerfCounter::RelationReturnedCached);
                return Ok(related.intersects(RelationComparisonResult::SUCCEEDED));
            }
        }
        if self
            .tables
            .flags_of(source)
            .intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE)
            || self
                .tables
                .flags_of(target)
                .intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE)
        {
            return self.check_type_related_to(source, target, relation);
        }
        Ok(false)
    }

    #[inline]
    fn count_relation_visit(&mut self) {
        if self.line_profile.count_relations {
            self.profile_ops[crate::line_profile::OP_RELATIONS] += 1;
        }
    }

    /// tsc-port: isSimpleTypeRelatedTo @6.0.3
    /// tsc-hash: 364b4fccbfeccb19bc4a4e11466fd7343a2e454b11f86fd9ef244dc4f26ba72b
    /// tsc-span: _tsc.js:64733-64761
    ///
    /// The enum arms route through isEnumTypeRelatedTo (relate.rs)
    /// with its enumRelation symbol-pair cache (M4 5.3b).
    pub fn is_simple_type_related_to(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
    ) -> CheckResult<bool> {
        self.simple_type_relation(source, target, relation, /*enum_error*/ None)
    }

    #[inline]
    fn simple_type_relation(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        enum_error: Option<&mut Option<EnumRelationError>>,
    ) -> CheckResult<bool> {
        let s = self.tables.flags_of(source).bits();
        let t = self.tables.flags_of(target).bits();
        // tsgo relater.go:205-280. A structured source can only match
        // any, unknown, non-primitive or an unknown-like union here. In
        // the reverse direction a structured target needs any (including
        // wildcard), never, a nullable source or the same union rule.
        // Enum-literal unions carry an additional flag and go through
        // the enum checks whenever the other operand can be an enum.
        const STRUCTURED: i32 = TypeFlags::OBJECT.bits()
            | TypeFlags::UNION.bits()
            | TypeFlags::INTERSECTION.bits()
            | TypeFlags::TYPE_PARAMETER.bits()
            | TypeFlags::INDEX.bits()
            | TypeFlags::INDEXED_ACCESS.bits()
            | TypeFlags::CONDITIONAL.bits()
            | TypeFlags::SUBSTITUTION.bits();
        const PLAIN_SOURCE: i32 = STRUCTURED
            | TypeFlags::UNKNOWN.bits()
            | TypeFlags::VOID.bits()
            | TypeFlags::NON_PRIMITIVE.bits();
        const SPECIAL_TARGET: i32 =
            TypeFlags::ANY.bits() | TypeFlags::UNKNOWN.bits() | TypeFlags::NON_PRIMITIVE.bits();
        const SPECIAL_SOURCE: i32 =
            TypeFlags::ANY.bits() | TypeFlags::NEVER.bits() | TypeFlags::NULLABLE.bits();
        if ((s & !PLAIN_SOURCE) | (t & SPECIAL_TARGET)) == 0
            || ((t & !STRUCTURED) | (s & SPECIAL_SOURCE)) == 0
        {
            let related = t & TypeFlags::UNION.bits() != 0
                && matches!(
                    relation,
                    RelationKind::Assignable | RelationKind::Comparable
                )
                && self.is_unknown_like_union_type(target)?;
            return Ok(related);
        }
        if exact_enum_member_pair(s, t) {
            if self.literal_values_equal(source, target) {
                return self.relate_equal_enum_members(source, target, enum_error);
            }
            if let Some(error) = enum_error {
                *error = None;
            }
            return Ok(false);
        }
        self.simple_type_relation_worker(source, target, relation, enum_error, s, t)
    }

    #[inline(never)]
    fn simple_type_relation_worker(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        enum_error: Option<&mut Option<EnumRelationError>>,
        s: i32,
        t: i32,
    ) -> CheckResult<bool> {
        let collect_enum_error = enum_error.is_some();
        let mut collected_error = None;
        if t & TypeFlags::ANY.bits() != 0
            || s & TypeFlags::NEVER.bits() != 0
            || source == self.tables.intrinsics.wildcard
        {
            return Ok(true);
        }
        if t & TypeFlags::UNKNOWN.bits() != 0
            && !(relation == RelationKind::StrictSubtype && s & TypeFlags::ANY.bits() != 0)
        {
            return Ok(true);
        }
        if t & TypeFlags::NEVER.bits() != 0 {
            return Ok(false);
        }
        if s & TypeFlags::STRING_LIKE.bits() != 0 && t & TypeFlags::STRING.bits() != 0 {
            return Ok(true);
        }
        if s & TypeFlags::STRING_LITERAL.bits() != 0
            && s & TypeFlags::ENUM_LITERAL.bits() != 0
            && t & TypeFlags::STRING_LITERAL.bits() != 0
            && t & TypeFlags::ENUM_LITERAL.bits() == 0
            && self.literal_values_equal(source, target)
        {
            return Ok(true);
        }
        if s & TypeFlags::NUMBER_LIKE.bits() != 0 && t & TypeFlags::NUMBER.bits() != 0 {
            return Ok(true);
        }
        if s & TypeFlags::NUMBER_LITERAL.bits() != 0
            && s & TypeFlags::ENUM_LITERAL.bits() != 0
            && t & TypeFlags::NUMBER_LITERAL.bits() != 0
            && t & TypeFlags::ENUM_LITERAL.bits() == 0
            && self.literal_values_equal(source, target)
        {
            return Ok(true);
        }
        if s & TypeFlags::BIG_INT_LIKE.bits() != 0 && t & TypeFlags::BIG_INT.bits() != 0 {
            return Ok(true);
        }
        if s & TypeFlags::BOOLEAN_LIKE.bits() != 0 && t & TypeFlags::BOOLEAN.bits() != 0 {
            return Ok(true);
        }
        if s & TypeFlags::ES_SYMBOL_LIKE.bits() != 0 && t & TypeFlags::ES_SYMBOL.bits() != 0 {
            return Ok(true);
        }
        if s & TypeFlags::ENUM.bits() != 0 && t & TypeFlags::ENUM.bits() != 0 {
            let source_symbol = self
                .tables
                .type_of(source)
                .symbol
                .expect("enum types carry their symbol");
            let target_symbol = self
                .tables
                .type_of(target)
                .symbol
                .expect("enum types carry their symbol");
            if self.binder.symbol(source_symbol).escaped_name
                == self.binder.symbol(target_symbol).escaped_name
            {
                match self.enum_type_relation(source_symbol, target_symbol, collect_enum_error)? {
                    EnumRelationOutcome::Related => {
                        return Ok(true);
                    }
                    EnumRelationOutcome::Unrelated(error) => collected_error = error,
                }
            }
        }
        if s & TypeFlags::ENUM_LITERAL.bits() != 0 && t & TypeFlags::ENUM_LITERAL.bits() != 0 {
            let source_symbol = self
                .tables
                .type_of(source)
                .symbol
                .expect("enum literal types carry their symbol");
            let target_symbol = self
                .tables
                .type_of(target)
                .symbol
                .expect("enum literal types carry their symbol");
            if s & TypeFlags::UNION.bits() != 0 && t & TypeFlags::UNION.bits() != 0 {
                match self.enum_type_relation(source_symbol, target_symbol, collect_enum_error)? {
                    EnumRelationOutcome::Related => {
                        return Ok(true);
                    }
                    EnumRelationOutcome::Unrelated(error) => collected_error = error,
                }
            }
            if s & TypeFlags::LITERAL.bits() != 0
                && t & TypeFlags::LITERAL.bits() != 0
                && self.literal_values_equal(source, target)
            {
                match self.enum_type_relation(source_symbol, target_symbol, collect_enum_error)? {
                    EnumRelationOutcome::Related => {
                        return Ok(true);
                    }
                    EnumRelationOutcome::Unrelated(error) => collected_error = error,
                }
            }
        }
        if s & TypeFlags::UNDEFINED.bits() != 0
            && ((!self.tables.strict_null_checks
                && t & TypeFlags::UNION_OR_INTERSECTION.bits() == 0)
                || t & (TypeFlags::UNDEFINED.bits() | TypeFlags::VOID.bits()) != 0)
        {
            return Ok(true);
        }
        if s & TypeFlags::NULL.bits() != 0
            && ((!self.tables.strict_null_checks
                && t & TypeFlags::UNION_OR_INTERSECTION.bits() == 0)
                || t & TypeFlags::NULL.bits() != 0)
        {
            return Ok(true);
        }
        if s & TypeFlags::OBJECT.bits() != 0 && t & TypeFlags::NON_PRIMITIVE.bits() != 0 {
            let strict_subtype_exclusion = relation == RelationKind::StrictSubtype
                && self.is_empty_anonymous_object_type(source)?
                && !self
                    .tables
                    .object_flags_of(source)
                    .intersects(ObjectFlags::FRESH_LITERAL);
            if !strict_subtype_exclusion {
                return Ok(true);
            }
        }
        if relation == RelationKind::Assignable || relation == RelationKind::Comparable {
            if s & TypeFlags::ANY.bits() != 0 {
                return Ok(true);
            }
            if s & TypeFlags::NUMBER.bits() != 0
                && (t & TypeFlags::ENUM.bits() != 0
                    || (t & TypeFlags::NUMBER_LITERAL.bits() != 0
                        && t & TypeFlags::ENUM_LITERAL.bits() != 0))
            {
                return Ok(true);
            }
            if s & TypeFlags::NUMBER_LITERAL.bits() != 0
                && s & TypeFlags::ENUM_LITERAL.bits() == 0
                && (t & TypeFlags::ENUM.bits() != 0
                    || (t & TypeFlags::NUMBER_LITERAL.bits() != 0
                        && t & TypeFlags::ENUM_LITERAL.bits() != 0
                        && self.literal_values_equal(source, target)))
            {
                return Ok(true);
            }
            if self.is_unknown_like_union_type(target)? {
                return Ok(true);
            }
        }
        if let Some(enum_error) = enum_error {
            *enum_error = collected_error;
        }
        Ok(false)
    }

    /// These literal flags leave only the enum relation after the values match.
    #[inline(never)]
    fn relate_equal_enum_members(
        &mut self,
        source: TypeId,
        target: TypeId,
        enum_error: Option<&mut Option<EnumRelationError>>,
    ) -> CheckResult<bool> {
        debug_assert!(
            exact_enum_member_pair(
                self.tables.flags_of(source).bits(),
                self.tables.flags_of(target).bits()
            ) && self.literal_values_equal(source, target)
        );
        let symbol = |ty| self.tables.type_of(ty).symbol.expect("enum member symbol");
        match self.enum_type_relation(symbol(source), symbol(target), enum_error.is_some())? {
            EnumRelationOutcome::Related => Ok(true),
            EnumRelationOutcome::Unrelated(detail) => {
                if let Some(error) = enum_error {
                    *error = detail;
                }
                Ok(false)
            }
        }
    }

    #[inline]
    fn regular_relation_operand(&self, ty: TypeId) -> TypeId {
        if self.tables.is_fresh_literal_type(ty) {
            self.tables
                .type_of(ty)
                .regular_type()
                .expect("fresh literals have regular links")
        } else {
            ty
        }
    }

    /// Every relation rejects unequal literal values before entering a
    /// relation frame. A caller trying both directions or several kinds of
    /// relation can use the same rejection for the whole pair. Different
    /// enum members can have equal values, including across enum types.
    #[inline]
    pub(crate) fn unequal_value_literals(&self, a: TypeId, b: TypeId) -> bool {
        let values =
            TypeFlags::STRING_LITERAL | TypeFlags::NUMBER_LITERAL | TypeFlags::BIG_INT_LITERAL;
        if a == b
            || !self.tables.flags_of(a).intersects(values)
            || !self.tables.flags_of(b).intersects(values)
        {
            return false;
        }
        let a = self.regular_relation_operand(a);
        let b = self.regular_relation_operand(b);
        a != b && self.compare_value_literals(a, b) == LiteralComparison::Unequal
    }

    fn literal_values_equal(&self, source: TypeId, target: TypeId) -> bool {
        self.tables.literal_type_values_equal(source, target)
    }

    /// After regularization and the ID equality check, distinct ordinary
    /// literals of one kind have unequal values. Enum members can share a
    /// value with another member or an ordinary literal.
    #[inline]
    fn compare_value_literals(&self, source: TypeId, target: TypeId) -> LiteralComparison {
        let value =
            TypeFlags::STRING_LITERAL | TypeFlags::NUMBER_LITERAL | TypeFlags::BIG_INT_LITERAL;
        let allowed = value | TypeFlags::ENUM_LITERAL;
        let s = self.tables.flags_of(source);
        if !s.intersects(value) || !allowed.contains(s) {
            return LiteralComparison::Other;
        }
        let t = self.tables.flags_of(target);
        if !t.intersects(value) || !allowed.contains(t) {
            return LiteralComparison::Other;
        }
        if s & value != t & value {
            return LiteralComparison::Unequal;
        }
        if s == t
            && matches!(
                s,
                TypeFlags::STRING_LITERAL | TypeFlags::NUMBER_LITERAL | TypeFlags::BIG_INT_LITERAL
            )
        {
            debug_assert!(!self.literal_values_equal(source, target));
            return LiteralComparison::Unequal;
        }
        if !self.literal_values_equal(source, target) {
            LiteralComparison::Unequal
        } else if exact_enum_member_pair(s.bits(), t.bits()) {
            LiteralComparison::EqualEnumMembers
        } else {
            LiteralComparison::Other
        }
    }

    /// tsc-port: isUnknownLikeUnionType @6.0.3
    /// tsc-hash: db66676e0affd408e748429ddd64881c82c0a42b92b120e2c54f6726f6e3fed4
    /// tsc-span: _tsc.js:64653-64662
    #[inline]
    fn is_unknown_like_union_type(&mut self, ty: TypeId) -> CheckResult<bool> {
        if !self.tables.strict_null_checks || !self.tables.flags_of(ty).intersects(TypeFlags::UNION)
        {
            return Ok(false);
        }
        let flags = self.tables.object_flags_of(ty);
        if flags.intersects(ObjectFlags::IS_UNKNOWN_LIKE_UNION_COMPUTED) {
            return Ok(flags.intersects(ObjectFlags::IS_UNKNOWN_LIKE_UNION));
        }
        self.compute_unknown_like_union_type(ty)
    }

    /// Publish the verdict after the fallible member queries have finished.
    #[cold]
    #[inline(never)]
    fn compute_unknown_like_union_type(&mut self, ty: TypeId) -> CheckResult<bool> {
        let TypeData::Union { types, .. } = self.tables.type_of(ty).data else {
            unreachable!("union flag implies union data");
        };
        let types = self.tables.list_copy(types);
        let is_unknown_like = types.len() >= 3
            && self
                .tables
                .flags_of(types[0])
                .intersects(TypeFlags::UNDEFINED)
            && self.tables.flags_of(types[1]).intersects(TypeFlags::NULL)
            && {
                let mut any_empty = false;
                for &t in types.iter() {
                    if self.is_empty_anonymous_object_type(t)? {
                        any_empty = true;
                        break;
                    }
                }
                any_empty
            };
        let new_flags = self.tables.object_flags_of(ty).bits()
            | ObjectFlags::IS_UNKNOWN_LIKE_UNION_COMPUTED.bits()
            | if is_unknown_like {
                ObjectFlags::IS_UNKNOWN_LIKE_UNION.bits()
            } else {
                0
            };
        self.tables.type_mut(ty).object_flags = ObjectFlags::from_bits(new_flags);
        Ok(self
            .tables
            .object_flags_of(ty)
            .intersects(ObjectFlags::IS_UNKNOWN_LIKE_UNION))
    }

    /// tsc-port: getNormalizedType @6.0.3
    /// tsc-hash: 15b1858f4522bdb103fa55510c586405f260560a3545e142a6a032ea8ac0b792
    /// tsc-span: _tsc.js:64807-64813
    ///
    /// Deferred (node-carrying) references normalize to their eager
    /// twin (createNormalizedTypeReference over the forced arguments).
    #[inline]
    pub fn get_normalized_type(&mut self, ty: TypeId, writing: bool) -> CheckResult<TypeId> {
        let header = self.tables.type_of(ty);
        if header.flags == TypeFlags::UNION
            && !header
                .object_flags
                .intersects(ObjectFlags::REFERENCE | ObjectFlags::CONTAINS_INTERSECTIONS)
        {
            return Ok(ty);
        }
        if !header.flags.intersects(
            TypeFlags::UNION_OR_INTERSECTION | TypeFlags::SUBSTITUTION | TypeFlags::SIMPLIFIABLE,
        ) && !header.object_flags.intersects(ObjectFlags::REFERENCE)
        {
            // A literal normalizes in at most one step. Its regular twin
            // has the same flags and is itself a fixed point. Enum
            // unions still go through union normalization.
            if header.flags.intersects(TypeFlags::FRESHABLE) && header.fresh_type() == Some(ty) {
                let regular = header
                    .regular_type()
                    .expect("fresh literals have regular links");
                debug_assert_eq!(self.tables.flags_of(regular), header.flags);
                debug_assert!(!self.tables.is_fresh_literal_type(regular));
                return Ok(regular);
            }
            return Ok(ty);
        }
        // A non-deferred, non-tuple reference has just one remaining
        // normalization step. A previous search for an equivalent base
        // can already have established that this reference is final.
        if header.flags == TypeFlags::OBJECT
            && header
                .object_flags
                .contains(ObjectFlags::REFERENCE | ObjectFlags::IDENTICAL_BASE_TYPE_CALCULATED)
            && !header
                .object_flags
                .intersects(ObjectFlags::IDENTICAL_BASE_TYPE_EXISTS)
            && header.deferred_node_position() == 0
            && !self.tables.is_tuple_type(ty)
        {
            return Ok(ty);
        }
        self.get_normalized_type_worker(ty, writing)
    }

    #[inline(never)]
    fn get_normalized_type_worker(&mut self, mut ty: TypeId, writing: bool) -> CheckResult<TypeId> {
        loop {
            let flags = self.tables.flags_of(ty);
            // An indexed access or conditional type (the simplifiable kinds)
            // is no literal, object or union, so its arm below is the only
            // one that can apply: test it first. Inference's matching probes
            // normalize conditional types millions of times.
            let t = if flags.intersects(TypeFlags::SIMPLIFIABLE) {
                self.get_simplified_type(ty, writing)?
            } else if self.tables.is_fresh_literal_type(ty) {
                self.tables
                    .type_of(ty)
                    .regular_type()
                    .expect("fresh literals have regular links")
            } else if self.is_generic_tuple_type(ty) {
                self.get_normalized_tuple_type(ty, writing)?
            } else if self
                .tables
                .object_flags_of(ty)
                .intersects(ObjectFlags::REFERENCE)
                && !matches!(self.tables.type_of(ty).data, TypeData::TupleTarget(_))
            {
                if self.type_deferred_node(ty).is_some() {
                    let target = self.tables.reference_target(ty);
                    let arguments = self.get_type_argument_list(ty)?;
                    let arguments = self.tables.list_copy(arguments);
                    self.create_normalized_type_reference_forced(target, &arguments)?
                } else {
                    self.get_single_base_for_non_augmenting_subtype(ty)?
                        .unwrap_or(ty)
                }
            } else if flags.intersects(TypeFlags::UNION_OR_INTERSECTION) {
                self.get_normalized_union_or_intersection_type(ty, writing)?
            } else if flags.intersects(TypeFlags::SUBSTITUTION) {
                if writing {
                    let TypeData::Substitution(data) = self.tables.type_of(ty).data else {
                        unreachable!("Substitution flag implies substitution data");
                    };
                    data.base_type
                } else {
                    self.get_substitution_intersection(ty)?
                }
            } else {
                ty
            };
            if t == ty {
                return Ok(t);
            }
            ty = t;
        }
    }

    /// tsc-port: getSingleBaseForNonAugmentingSubtype @6.0.3
    /// tsc-hash: 587ed64c85dc88067b489e77dd0d80526ba1e2da68c3476319f36cb8f840205e
    /// tsc-span: _tsc.js:67686-67714
    ///
    /// The class base-type-node kind gate (67695-67700) sits before
    /// class bases exist — class members are 5.3e, but the gate is
    /// syntax-only and ports now.
    pub(crate) fn get_single_base_for_non_augmenting_subtype(
        &mut self,
        ty: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        if !self
            .tables
            .object_flags_of(ty)
            .intersects(ObjectFlags::REFERENCE)
        {
            return Ok(None);
        }
        let target = self.tables.reference_target(ty);
        if !self
            .tables
            .object_flags_of(target)
            .intersects(ObjectFlags::CLASS_OR_INTERFACE)
        {
            return Ok(None);
        }
        if self
            .tables
            .object_flags_of(ty)
            .intersects(ObjectFlags::IDENTICAL_BASE_TYPE_CALCULATED)
        {
            return Ok(
                if self
                    .tables
                    .object_flags_of(ty)
                    .intersects(ObjectFlags::IDENTICAL_BASE_TYPE_EXISTS)
                {
                    *self.links.type_cold().cached_equivalent_base_type.get(ty)
                } else {
                    None
                },
            );
        }
        // The flag and equivalent-base slot are both monotone links that
        // persist from a relation candidate too (tsc marks the type once).
        let speculative = false;
        let with_calculated = self.tables.object_flags_of(ty).bits()
            | ObjectFlags::IDENTICAL_BASE_TYPE_CALCULATED.bits();
        self.tables.type_mut(ty).object_flags = ObjectFlags::from_bits(with_calculated);
        if self
            .tables
            .type_of(target)
            .symbol
            .is_some_and(|symbol| self.symbol_flags(symbol).intersects(SymbolFlags::CLASS))
        {
            // 67695-67700: the collapse only applies when the extends
            // expression is a plain identifier/property access.
            if let Some(base_type_node) = self.get_base_type_node_of_class(target) {
                let expression = match &self
                    .binder
                    .source_of_node(base_type_node)
                    .arena
                    .node(base_type_node)
                    .data()
                {
                    tsc_syntax::NodeData::ExpressionWithTypeArguments(data) => data.expression,
                    _ => None,
                };
                let is_simple = expression.is_some_and(|expression| {
                    matches!(
                        self.kind_of(expression),
                        tsc_syntax::SyntaxKind::Identifier
                            | tsc_syntax::SyntaxKind::PropertyAccessExpression
                    )
                });
                if !is_simple {
                    return Ok(None);
                }
            }
        }
        let bases = self.get_base_type_list(target)?;
        if bases.len() != 1 {
            return Ok(None);
        }
        let target_symbol = self
            .tables
            .type_of(target)
            .symbol
            .expect("class/interface targets carry their symbol");
        if !self.get_members_of_symbol(target_symbol)?.is_empty() {
            return Ok(None);
        }
        let target_parameters: Vec<TypeId> = match &self.tables.type_of(target).data {
            TypeData::GenericType {
                type_parameters, ..
            } => self.tables.list(*type_parameters).to_vec(),
            _ => Vec::new(),
        };
        let mut instantiated_base = if target_parameters.is_empty() {
            bases[0]
        } else {
            let arguments = self.get_type_argument_list(ty)?;
            let arguments = self.tables.list_copy(arguments);
            let mapper = self.create_type_mapper(
                &target_parameters,
                Some(&arguments[..target_parameters.len()]),
            );
            self.instantiate_type(bases[0], Some(mapper))?
        };
        let arguments = self.get_type_argument_list(ty)?;
        let arguments = self.tables.list_copy(arguments);
        if arguments.len() > target_parameters.len() {
            let last = *arguments.last().expect("nonempty argument list");
            instantiated_base = self.get_type_with_this_argument(
                instantiated_base,
                Some(last),
                /*need_apparent_type*/ false,
            )?;
        }
        if !speculative {
            let with_exists = self.tables.object_flags_of(ty).bits()
                | ObjectFlags::IDENTICAL_BASE_TYPE_EXISTS.bits();
            self.tables.type_mut(ty).object_flags = ObjectFlags::from_bits(with_exists);
            self.links
                .ty_mut_cached_equivalent_base_type(ty, instantiated_base);
        }
        Ok(Some(instantiated_base))
    }

    /// tsc-port: getNormalizedUnionOrIntersectionType @6.0.3
    /// tsc-hash: 3dae128d6a34d9e3525686ca6159a04b73c849d6f3c552641a7f2f6c2e03cbb1
    /// tsc-span: _tsc.js:64814-64826
    ///
    /// getReducedType is REAL (structural.rs; the review pin
    /// `{kind:"a"}&{kind:"b"}` → `{q:number}` caught the identity
    /// stub); getReducedApparentType stays M4 5.3.
    fn get_normalized_union_or_intersection_type(
        &mut self,
        ty: TypeId,
        writing: bool,
    ) -> CheckResult<TypeId> {
        let reduced = self.get_reduced_type(ty)?;
        if reduced != ty {
            return Ok(reduced);
        }
        if self.tables.flags_of(ty).intersects(TypeFlags::INTERSECTION)
            && self.should_normalize_intersection(ty)?
        {
            let TypeData::Intersection { types } = self.tables.type_of(ty).data else {
                unreachable!("intersection flag implies intersection data");
            };
            let types = self.tables.list_copy(types);
            let mut normalized = Vec::with_capacity(types.len());
            let mut changed = false;
            for &t in types.iter() {
                let n = self.get_normalized_type(t, writing)?;
                changed |= n != t;
                normalized.push(n);
            }
            if changed {
                return self.get_intersection_type(&normalized, tsc_types::IntersectionFlags::NONE);
            }
        }
        Ok(ty)
    }

    /// tsc-port: shouldNormalizeIntersection @6.0.3
    /// tsc-hash: ac2985b3bcb9ba84f303ae672a68613c34772919f604484580cb8cb21b69edf1
    /// tsc-span: _tsc.js:64827-64836
    fn should_normalize_intersection(&mut self, ty: TypeId) -> CheckResult<bool> {
        let TypeData::Intersection { types } = self.tables.type_of(ty).data else {
            unreachable!("intersection flag implies intersection data");
        };
        let mut types = self.tables.cursor(types);
        let mut has_instantiable = false;
        let mut has_nullable_or_empty = false;
        while let Some(t) = types.next(&self.tables) {
            has_instantiable |= self.tables.flags_of(t).intersects(TypeFlags::INSTANTIABLE);
            has_nullable_or_empty |= self.tables.flags_of(t).intersects(TypeFlags::NULLABLE)
                || self.is_empty_anonymous_object_type(t)?;
            if has_instantiable && has_nullable_or_empty {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// tsc isGenericTupleType (67794) — the tables twin holds the body
    /// (getGenericObjectFlags reads it there since M4 5.2).
    /// tsc-port: isGenericTupleType @6.0.3
    /// tsc-hash: f741808e027436939d394e907796a4f2e0d4af5699ad71f6efa223032506de8b
    /// tsc-span: _tsc.js:67794-67796
    pub(crate) fn is_generic_tuple_type(&self, ty: TypeId) -> bool {
        self.tables.is_generic_tuple_type(ty)
    }

    /// tsc-port: getNormalizedTupleType @6.0.3
    /// tsc-hash: 5e3b7a86845b858ca8bb7bc77565a77978ae9c5b794e1c5bf53bd572dac4bec3
    /// tsc-span: _tsc.js:64837-64841
    ///
    /// The checker keeps its eager re-expansion of the tuple reference,
    /// but first simplifies every SIMPLIFIABLE element in the requested
    /// reading/writing direction, matching tsc's sameMap step.
    fn get_normalized_tuple_type(&mut self, ty: TypeId, writing: bool) -> CheckResult<TypeId> {
        let target = self.tables.reference_target(ty);
        // getTypeArguments (64838) — deferred tuple references force
        // lazily; the wrapper pre-forces variadic elements for the
        // tables re-expansion.
        let arity = match &self.tables.type_of(target).data {
            TypeData::TupleTarget(data) => {
                let data = self.tables.tuple_target(*data);
                self.tables.list(data.type_parameters).len()
            }
            _ => unreachable!("generic tuple targets a tuple target"),
        };
        let mut elements = self.get_type_arguments(ty)?.to_vec();
        elements.truncate(arity);
        for element in &mut elements {
            if self
                .tables
                .flags_of(*element)
                .intersects(TypeFlags::SIMPLIFIABLE)
            {
                *element = self.get_simplified_type(*element, writing)?;
            }
        }
        self.create_normalized_type_reference_forced(target, &elements)
    }

    /// tsc-port: checkTypeRelatedTo @6.0.3
    /// tsc-hash: 3ce5a7fee9a3a4c896a2e34f5f2d8ff2e385b952cc67b32c7e4ec94fd8565fc8
    /// tsc-span: _tsc.js:64842-67230
    ///
    /// The boolean entry uses tsc's reportErrors=false mode. Diagnostic
    /// callers use relation_error_output_with_context below. The
    /// overflow path caches Failed|ComplexityOverflow /
    /// Failed|StackDepthOverflow exactly like 64872-64882.
    pub fn check_type_related_to(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
    ) -> CheckResult<bool> {
        let relation_count = (16_000_000 - self.relations.cache(relation).len() as i64) >> 3;
        // tsgo checkTypeRelatedTo reads its budget (relationCount) before isRelatedTo
        // normalizes; a pair that falls through below keeps that order.
        if relation == RelationKind::Identity
            && source != target
            && self
                .tables
                .flags_of(source)
                .intersects(TypeFlags::CONDITIONAL)
                != self
                    .tables
                    .flags_of(target)
                    .intersects(TypeFlags::CONDITIONAL)
            && !(self.tables.flags_of(source).intersects(TypeFlags::OBJECT)
                && self
                    .tables
                    .flags_of(target)
                    .intersects(TypeFlags::PRIMITIVE))
        {
            // isRelatedTo's identity verdicts after normalization (tsgo
            // relater.go isRelatedTo): equal types relate, different
            // flags do not, equal singleton flags do. They write no
            // cache and report nothing, so they are answered before
            // checkTypeRelatedTo builds its frame. Inference's matching
            // probes (isTypeOrBaseIdenticalTo over union members) pair a
            // conditional type with another kind millions of times and
            // end here; only such pairs take this path, because a pair
            // that falls through normalizes again in the full check (to
            // the same types).
            let normalized_source = self.get_normalized_type(source, /*writing*/ false)?;
            let normalized_target = self.get_normalized_type(target, /*writing*/ true)?;
            if normalized_source == normalized_target {
                return Ok(true);
            }
            let flags = self.tables.flags_of(normalized_source);
            if flags != self.tables.flags_of(normalized_target) {
                return Ok(false);
            }
            if flags.intersects(TypeFlags::SINGLETON) {
                return Ok(true);
            }
        }
        let mut checker = RelationChecker::new(self, relation, relation_count);
        let result = checker.is_related_to(
            source,
            target,
            RecursionFlags::BOTH,
            /*report_errors*/ false,
            IntersectionState::NONE,
        )?;
        let overflow = checker.overflow_error_output(source, target)?;
        checker.recycle();
        if let Some(output) = overflow {
            self.report_relation_overflow(output);
        }
        Ok(is_true(result))
    }

    #[cold]
    #[inline(never)]
    fn report_relation_overflow(&mut self, output: RelationErrorOutput) {
        // Even a verdict-only probe publishes a fresh overflow at
        // currentNode (64883-64888). Cached probes remain silent.
        let mut diagnostic = self.create_error(
            output.error_node,
            &diagnostics::Excessive_complexity_comparing_types_0_and_1,
            &[],
        );
        diagnostic.message = output.message;
        self.push_error_diagnostic(diagnostic);
    }

    /// tsc-port: checkTypeRelatedTo @6.0.3 (reporting-mode result)
    /// tsc-hash: bf733d6181fb759f6b95d8beca1b21a072e94e36deeb94708fba113be2f8e601
    /// tsc-span: _tsc.js:64842-64936
    ///
    /// The ordinary boolean API intentionally enters with no error
    /// node. Diagnostic callers enter a fresh reporting walk instead:
    /// failed cached relations are replayed below, and every recursive
    /// `isRelatedTo` level performs the same read/write normalization
    /// before contributing its message-chain row.
    pub(crate) fn relation_error_output(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        head_message: &'static DiagnosticMessage,
    ) -> CheckResult<Option<RelationErrorOutput>> {
        self.relation_error_output_with_context(source, target, relation, Some(head_message), None)
    }

    /// The containing-message-chain face of `checkTypeRelatedTo`.
    /// `issueMemberSpecificError` uses this with no head message: the
    /// relation builds its own inner 2322-family chain, then tsc
    /// prepends the caller-provided member row.
    /// tsrs-native: owned-result adapter for tsc's closure-local
    /// checkTypeRelatedTo errorInfo and containingMessageChain output.
    pub(crate) fn relation_error_output_with_context(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        head_message: Option<&'static DiagnosticMessage>,
        containing_message_chain: Option<MessageChain>,
    ) -> CheckResult<Option<RelationErrorOutput>> {
        self.relation_error_output_with_context_at(
            source,
            target,
            relation,
            head_message,
            containing_message_chain,
            None,
        )
    }

    /// tsrs-native: project tsc's mutable errorNode closure slot into an
    /// explicit argument and return only the owned relation diagnostic.
    ///
    /// Rust-owned projection of tsc's mutable `errorNode` closure slot.
    /// Nested relation reporters may narrow the diagnostic from the caller's
    /// expression to a concrete property declaration without mutating AST
    /// nodes or retaining a checker borrow in the returned value.
    pub(crate) fn relation_error_output_with_context_at(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        head_message: Option<&'static DiagnosticMessage>,
        containing_message_chain: Option<MessageChain>,
        error_node: Option<tsc_syntax::NodeId>,
    ) -> CheckResult<Option<RelationErrorOutput>> {
        Ok(self
            .check_relation_with_error_output_at(
                source,
                target,
                relation,
                head_message,
                containing_message_chain,
                error_node,
            )?
            .1)
    }

    /// tsc-port: checkTypeRelatedTo @6.0.3 (reporting-mode output face)
    /// tsc-hash: bf733d6181fb759f6b95d8beca1b21a072e94e36deeb94708fba113be2f8e601
    /// tsc-span: _tsc.js:64842-64936
    ///
    /// Direct reporting entry for tsc's `checkTypeRelatedTo`.
    ///
    /// Unlike `isTypeRelatedTo`, this starts the relation frame with
    /// `reportErrors` enabled. Keeping the verdict and its diagnostic
    /// output together is semantically significant: a preliminary
    /// boolean walk can publish failed cache entries that nested
    /// non-reporting overload probes would observe during a replay,
    /// changing `Maybe` branches into hard failures.
    pub(crate) fn check_relation_with_error_output_at(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        head_message: Option<&'static DiagnosticMessage>,
        containing_message_chain: Option<MessageChain>,
        error_node: Option<tsc_syntax::NodeId>,
    ) -> CheckResult<(bool, Option<RelationErrorOutput>)> {
        let mut containing_message_chain = containing_message_chain;
        self.check_relation_with_error_output_at_worker(
            source,
            target,
            relation,
            head_message,
            containing_message_chain.as_mut(),
            error_node,
        )
    }

    /// tsrs-native: borrowed containing-chain face used by one applicability
    /// run. Upstream passes a closure returning the same mutable chain to each
    /// reporting relation, so every successful attachment advances its tail.
    pub(crate) fn check_relation_with_shared_message_chain_at(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        head_message: Option<&'static DiagnosticMessage>,
        containing_message_chain: &mut MessageChain,
        error_node: Option<tsc_syntax::NodeId>,
    ) -> CheckResult<(bool, Option<RelationErrorOutput>)> {
        self.check_relation_with_error_output_at_worker(
            source,
            target,
            relation,
            head_message,
            Some(containing_message_chain),
            error_node,
        )
    }

    fn check_relation_with_error_output_at_worker(
        &mut self,
        source: TypeId,
        target: TypeId,
        relation: RelationKind,
        head_message: Option<&'static DiagnosticMessage>,
        containing_message_chain: Option<&mut MessageChain>,
        error_node: Option<tsc_syntax::NodeId>,
    ) -> CheckResult<(bool, Option<RelationErrorOutput>)> {
        let relation_count = (16_000_000 - self.relations.cache(relation).len() as i64) >> 3;
        let mut checker = RelationChecker::new(self, relation, relation_count);
        checker.error_state.error_node = error_node;
        let result = checker.is_related_to_with_head(
            source,
            target,
            RecursionFlags::BOTH,
            /*report_errors*/ true,
            head_message,
            IntersectionState::NONE,
        )?;
        if let Some(output) = checker.overflow_error_output(source, target)? {
            // The overflow row bypasses errorInfo and the containing chain.
            // Its consumer owns publication so later related-info additions
            // do not create a second, distinct diagnostic in the program.
            checker.recycle();
            return Ok((!is_false(result), Some(output)));
        }
        // checkTypeRelatedTo publishes `errorInfo` independently of its
        // ternary verdict, then returns `result !== False`. A recursive
        // relation may therefore finish as `Maybe` while still owning a
        // diagnostic chain; treating that truthy verdict as "no output"
        // drops diagnostics produced during JSX child elaboration.
        let related = !is_false(result);
        let mut message = checker.error_state.take_diagnostic_chain();
        // tsgo checkTypeRelatedTo (relater.go:383-392): when the type of a
        // namespace-style import fails but the module it stands for would
        // relate, the diagnostic also points at the import.
        if head_message.is_some() && is_false(result) && message.is_some() {
            if let Some(symbol) = checker.st.tables.type_of(source).symbol {
                let originating_import = *checker
                    .st
                    .links
                    .symbol_cold()
                    .originating_import
                    .get(symbol);
                let module = checker.st.links.read_symbol(symbol, |links| links.target);
                if let (Some(import), Some(module)) = (originating_import, module) {
                    if !checker.st.is_import_call(import) {
                        let module_type = checker.st.get_type_of_symbol(module)?;
                        if checker
                            .st
                            .check_type_related_to(module_type, target, relation)?
                        {
                            let info = checker.st.related_info_for_node(
                                import,
                                &diagnostics::Type_originates_at_this_import_A_namespace_style_import_cannot_be_called_or_constructed_and_will_cause_a_failure_at_runtime_Consider_using_a_default_import_or_import_require_here_instead,
                                &[],
                            );
                            checker.associate_related_info(info);
                        }
                    }
                }
            }
        }
        // W2c/W2e: the elaboration chain carries its display-class reasons;
        // it is marked BEFORE any containing chain wraps it, so a published
        // diagnostic that nests or relates it is still recognized.
        let elaboration_reasons =
            checker.error_state.order_sensitive | checker.st.order_guard.take_structural();
        if let (Some(chain), true) = (&message, elaboration_reasons != 0) {
            checker
                .st
                .order_guard
                .mark_chain(chain, elaboration_reasons);
        }
        let mut used_containing_message_chain = false;
        if let Some(containing) = containing_message_chain {
            if let Some(inner) = message.take() {
                fn append_to_leaf(chain: &mut MessageChain, inner: MessageChain) {
                    if chain.next.is_empty() {
                        chain.next_present = true;
                        chain.next.push(inner);
                    } else {
                        append_to_leaf(
                            chain
                                .next
                                .first_mut()
                                .expect("non-empty chain has a first child"),
                            inner,
                        );
                    }
                }
                append_to_leaf(containing, inner);
                message = Some(containing.clone());
                used_containing_message_chain = true;
            }
        }
        // tsgo createDiagnosticChainFromErrorChain: the leaf diagnostic takes
        // the relater's related information and every chain built over it
        // (NewDiagnosticChain) takes it too, so each nested entry carries
        // it; the head's copy is the diagnostic's own.
        let related_info = checker
            .error_state
            .related_info
            .take()
            .map(Rc::unwrap_or_clone)
            .unwrap_or_default();
        fn carry_related(chain: &mut MessageChain, related: &[tsc_diagnostics::RelatedInfo]) {
            for next in &mut chain.next {
                next.related = related.to_vec();
                carry_related(next, related);
            }
        }
        if let Some(message) = message.as_mut() {
            if !related_info.is_empty() {
                carry_related(message, &related_info);
            }
        }
        let error_node = checker.error_state.error_node;
        checker.recycle();
        Ok((
            related,
            message.map(|message| RelationErrorOutput {
                message,
                related: related_info,
                error_node,
                used_containing_message_chain,
            }),
        ))
    }
}

/// What hasExcessProperties found — the worker's verdict/report faces
/// diverge on head handling: an unknown property reports the
/// parent-skipped 2353/2561 and the relation head never lands; a
/// discriminant incompatibility reports only a chain row in tsc, so
/// the head stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExcessPropertyOutcome {
    None,
    UnknownProperty { diagnostic: Option<Box<Diagnostic>> },
    Incompatible,
}

enum ExcessPropertyReportKind {
    Jsx {
        source_text: JsString,
        target_text: JsString,
        prop_text: JsString,
        suggestion: Option<JsString>,
    },
    ObjectLiteral {
        target_text: JsString,
        prop_text: JsString,
        suggestion: Option<JsString>,
    },
}

struct ExcessPropertyReport {
    node: tsc_syntax::NodeId,
    kind: ExcessPropertyReportKind,
}

/// The diagnostic value produced by one reporting-mode relation walk.
///
/// tsc keeps this state in the `checkTypeRelatedTo` closure. Rust keeps
/// verdict and diagnostic entry points separate, so the closure result
/// is returned to the caller and attached to the caller's error node.
pub(crate) struct RelationErrorOutput {
    pub(crate) message: MessageChain,
    pub(crate) related: Vec<RelatedInfo>,
    pub(crate) error_node: Option<tsc_syntax::NodeId>,
    pub(crate) used_containing_message_chain: bool,
}

/// One row of tsgo's relation error chain (`ErrorChain`,
/// relater.go:2574-2578).
#[derive(Clone)]
struct ErrorChainEntry {
    next: Option<Rc<ErrorChainEntry>>,
    message: &'static DiagnosticMessage,
    args: Vec<JsString>,
}

#[derive(Clone, Default)]
pub(crate) struct RelationErrorState {
    /// tsgo's immutable `errorChain`, outermost row first. Snapshots keep
    /// its head instead of copying every row and message argument.
    /// The signature return-type markers stay in
    /// it for `report_error_js`'s transformations and are elided when the
    /// diagnostic chain is built (createDiagnosticChainFromErrorChain).
    error_chain: Option<Rc<ErrorChainEntry>>,
    /// Go snapshots a slice header. An absent list allocates nothing;
    /// appending to a shared prefix keeps the saved snapshot unchanged.
    related_info: Option<Rc<Vec<RelatedInfo>>>,
    /// Rust owns diagnostic chains instead of retaining tsgo's pointer
    /// identity. This revision is the identity token used by
    /// structuredTypeRelatedTo's `errorChain == saveErrorState.errorChain`
    /// guard: reporting advances it and restoreErrorState restores it.
    error_info_revision: u64,
    /// tsc's closure-local mutable errorNode, owned as a copyable arena id.
    error_node: Option<tsc_syntax::NodeId>,
    /// W2c display-class order-sensitivity of the elaboration being built;
    /// saved and reset with the rest of the error state, so a discarded
    /// branch's displays never reach a published diagnostic.
    order_sensitive: u32,
}

/// tsgo-port: isConversionOrInterfaceImplementationMessage @7.1
/// (relater.go). These heads keep a missing-property row beneath them
/// instead of being replaced by it.
fn is_conversion_or_interface_implementation_message(message: &'static DiagnosticMessage) -> bool {
    [
        &diagnostics::Class_0_incorrectly_implements_interface_1,
        &diagnostics::Class_0_incorrectly_implements_class_1_Did_you_mean_to_extend_1_and_inherit_its_members_as_a_subclass,
        &diagnostics::Conversion_of_type_0_to_type_1_may_be_a_mistake_because_neither_type_sufficiently_overlaps_with_the_other_If_this_was_intentional_convert_the_expression_to_unknown_first,
        &diagnostics::Its_instance_type_0_is_not_a_valid_JSX_element,
        &diagnostics::Its_return_type_0_is_not_a_valid_JSX_element,
        &diagnostics::Its_element_type_0_is_not_a_valid_JSX_element,
    ]
    .iter()
    .any(|candidate| std::ptr::eq(*candidate, message))
}

impl RelationErrorState {
    /// tsgo: createDiagnosticChainFromErrorChain (relater.go:400-412).
    /// The rows elided in the compatibility pyramid (the signature
    /// return-type markers) are skipped; the chain is consumed.
    fn take_diagnostic_chain(&mut self) -> Option<MessageChain> {
        fn build(entry: Option<&ErrorChainEntry>) -> Option<MessageChain> {
            let entry = entry?;
            let next = build(entry.next.as_deref());
            if entry.message.elided_in_compatibility_pyramid {
                return next;
            }
            let head = MessageChain::new_js(entry.message, &entry.args);
            Some(match next {
                Some(next) => head.with_next(vec![next]),
                None => head,
            })
        }
        let entries = self.error_chain.take();
        build(entries.as_deref())
    }
}

/// Go chainDepth (relater.go): count the immutable next links.
fn error_chain_depth(chain: &Option<Rc<ErrorChainEntry>>) -> usize {
    let mut current = chain.as_deref();
    let mut depth = 0;
    while let Some(entry) = current {
        depth += 1;
        current = entry.next.as_deref();
    }
    depth
}

/// tsgo's `chainDepth` comparison in the indexed-access constraint retry
/// (relater.go:3510-3514): the original chain is kept when it is no
/// deeper than the retry's.
fn indexed_access_error_info_selection<'s>(
    original: &'s RelationErrorState,
    current: &'s RelationErrorState,
) -> Option<&'s RelationErrorState> {
    if original.error_chain.is_none() || current.error_chain.is_none() {
        return None;
    }
    Some(
        if error_chain_depth(&original.error_chain) <= error_chain_depth(&current.error_chain) {
            original
        } else {
            current
        },
    )
}

fn variance_error_info_selection<'s>(
    original: Option<&'s RelationErrorState>,
    current: &'s RelationErrorState,
    saved: &'s RelationErrorState,
) -> &'s RelationErrorState {
    original
        .filter(|state| state.error_chain.is_some())
        .or_else(|| current.error_chain.is_some().then_some(current))
        .unwrap_or(saved)
}

/// tsgo: getPropertyNameArg (relater.go:4958-4964).
fn property_name_arg(arg: Option<&JsString>) -> JsString {
    let arg = arg.cloned().unwrap_or_default();
    if arg.starts_with("\"") || arg.starts_with("'") || arg.starts_with("`") {
        let mut wrapped = JsString::from("[");
        wrapped.push_js(arg.as_js());
        wrapped.push_str("]");
        return wrapped;
    }
    arg
}

/// tsgo: addToDottedName (relater.go:4912-4932).
fn add_to_dotted_name(head: JsString, tail: &JsString) -> JsString {
    let head = if head.starts_with("new ") {
        let mut wrapped = JsString::from("(");
        wrapped.push_js(head.as_js());
        wrapped.push_str(")");
        wrapped
    } else {
        head
    };
    let mut rest = tail.as_js();
    let mut prefix_bytes = 0;
    loop {
        if let Some(after) = rest.strip_prefix("(") {
            prefix_bytes += 1;
            rest = after;
        } else if let Some(after) = rest.strip_prefix("new ") {
            prefix_bytes += 4;
            rest = after;
        } else {
            break;
        }
    }
    let (prefix, suffix) = tail
        .as_js()
        .split_at_byte(prefix_bytes)
        .expect("the stripped prefixes are ASCII");
    let mut dotted = JsString::new();
    dotted.push_js(prefix);
    dotted.push_js(head.as_js());
    if !suffix.starts_with("[") {
        dotted.push_str(".");
    }
    dotted.push_js(suffix);
    dotted
}

fn is_excess_property_message(message: &'static DiagnosticMessage) -> bool {
    std::ptr::eq(
        message,
        &diagnostics::Object_literal_may_only_specify_known_properties_and_0_does_not_exist_in_type_1,
    ) || std::ptr::eq(
        message,
        &diagnostics::Object_literal_may_only_specify_known_properties_but_0_does_not_exist_in_type_1_Did_you_mean_to_write_2,
    )
}

/// Recursion state shared by a relation and its inference callbacks. Keeping
/// it in a box lets a nested walk take a different set of stacks and budget.
#[derive(Default)]
pub(crate) struct RelationWork {
    pub(crate) maybe_keys: Vec<CanonicalRelationKey>,
    pub(crate) maybe_keys_set: HashSet<CanonicalRelationKey>,
    pub(crate) source_stack: Vec<RelationStackEntry>,
    pub(crate) target_stack: Vec<RelationStackEntry>,
    pub(crate) maybe_count: usize,
    pub(crate) source_depth: usize,
    pub(crate) target_depth: usize,
    pub(crate) expanding_flags: ExpandingFlags,
    pub(crate) overflow: bool,
    pub(crate) relation_count: i64,
}

impl RelationWork {
    #[inline(never)]
    fn clear_stacks(&mut self) {
        self.maybe_keys.clear();
        self.maybe_keys_set.clear();
        self.source_stack.clear();
        self.target_stack.clear();
        self.maybe_count = 0;
        self.source_depth = 0;
        self.target_depth = 0;
        self.expanding_flags = ExpandingFlags::NONE;
    }
}

// A longer active prefix also has a hash index for cycle checks.
const MAYBE_SCAN_LIMIT: usize = 32;

pub(crate) struct RelationChecker<'r, 'a> {
    pub(crate) st: &'r mut CheckerState<'a>,
    pub(crate) relation: RelationKind,
    pub(crate) work: Box<RelationWork>,
    pub(crate) error_state: RelationErrorState,
}

/// The checkTypeRelatedTo frame state detached from its `st` borrow —
/// the port of tsc's isRelatedToWorker CLOSURE (67070-67080): when
/// compareSignaturesRelated hands compareTypes into
/// instantiateSignatureInContextOf (64507), the constraint clamp
/// (getInferredType 69300-69306) must compare under the LIVE frame —
/// same maybe stack, recursion depths, and budget. Rust can't store
/// that closure in the inference context, so the walker LOANS its
/// work record and PARKS the loan on the state
/// (`CheckerState::relation_frame_loan`) for the duration of the
/// iSICO call — a parameter cannot reach every consumer, because
/// getInferredType re-enters through the non-fixing mapper's deferred
/// thunks (69296-69298 constraint/default instantiation resolving
/// FORWARD slots mid-call). The clamp takes the loan from the slot,
/// re-assembles a RelationChecker per compare, and puts every
/// mutation (maybe cache entries, counts, overflow) back.
/// `intersection_state` is the closure's captured signatureRelatedTo
/// argument.
pub(crate) struct RelationFrame {
    pub(crate) relation: RelationKind,
    pub(crate) work: Box<RelationWork>,
    pub(crate) intersection_state: IntersectionState,
}

/// The parked state of a RelationFrame loan
/// (`CheckerState::relation_frame_loan`) — see RelationFrame. tsc's
/// closure is ambient over the whole iSICO call; this slot is its
/// Rust home so BOTH the explicit clamp compares and the re-entrant
/// resolutions through the non-fixing mapper's deferred thunks reach
/// the same live frame.
pub(crate) enum RelationFrameLoan {
    /// No RelationFrame-compare context is live (the only legal state
    /// outside a B8 generic-arm iSICO call).
    None,
    /// The walker's loan is parked; the clamp takes it around each
    /// compare and puts it back (mutations included) before
    /// returning, Err or not.
    Available(RelationFrame),
    /// A clamp compare has the fields checked out into its
    /// re-assembled walker. A RE-ENTRANT compare (lazy member
    /// instantiation inside the in-flight walk resolving a forward
    /// slot whose clamp fires) cannot alias them — it runs a FRESH
    /// sub-walk under the recorded relation/intersectionState
    /// (deviation from tsc's shared maybe-stack/budget, recorded at
    /// the consumer; fresh-walk relation-cache commits still land on
    /// `st`, and the pre-clamp memo (69296) bounds the re-entry
    /// depth by the slot count).
    InFlight {
        relation: RelationKind,
        intersection_state: IntersectionState,
    },
}

impl<'r, 'a> RelationChecker<'r, 'a> {
    pub(crate) fn new(st: &'r mut CheckerState<'a>, relation: RelationKind, budget: i64) -> Self {
        let mut work = st.relation_work_pool.pop().unwrap_or_default();
        work.relation_count = budget;
        Self {
            st,
            relation,
            work,
            error_state: RelationErrorState::default(),
        }
    }

    /// Retain the stack capacities. Diagnostic ownership ends with the walker.
    pub(crate) fn recycle(mut self) {
        // Every stack write follows push_active_key. Unwinding can reduce
        // maybe_count, but the keys vector keeps its high-water mark. An
        // empty vector means this walk never entered a recursive comparison.
        if self.work.maybe_keys.is_empty() {
            debug_assert!(self.work.source_stack.is_empty() && self.work.target_stack.is_empty());
            debug_assert!(self.work.maybe_keys_set.is_empty());
            debug_assert_eq!(self.work.maybe_count, 0);
            debug_assert_eq!((self.work.source_depth, self.work.target_depth), (0, 0));
            debug_assert!(self.work.expanding_flags == ExpandingFlags::NONE);
        } else {
            self.work.clear_stacks();
        }
        // Even a keyless walk may have exhausted its budget.
        self.work.overflow = false;
        self.work.relation_count = 0;
        self.st.relation_work_pool.push(self.work);
    }

    /// Park the live record during a state-level inference call. The lending
    /// walker keeps its diagnostics and an idle record until the loan returns.
    pub(crate) fn loan_frame(&mut self, intersection_state: IntersectionState) -> RelationFrame {
        let idle = self.st.relation_work_pool.pop().unwrap_or_default();
        RelationFrame {
            relation: self.relation,
            work: std::mem::replace(&mut self.work, idle),
            intersection_state,
        }
    }

    pub(crate) fn restore_frame(&mut self, frame: RelationFrame) {
        let idle = std::mem::replace(&mut self.work, frame.work);
        self.st.relation_work_pool.push(idle);
    }
}

/// The `sourceId`/`targetId` arguments of a relation's trace events.
fn relation_trace_args(source: TypeId, target: TypeId) -> tsc_types::tracing::Args {
    tsc_types::tracing::Args::new()
        .with("sourceId", crate::tracing::trace_type_id(source))
        .with("targetId", crate::tracing::trace_type_id(target))
}

impl<'r, 'a> RelationChecker<'r, 'a> {
    /// tsgo-port: Relater.traceUnionsOrIntersectionsTooLarge @7.1
    /// (checker/relater.go:5030-5046): a `--generateTrace` instant for a
    /// relation of two unions or intersections whose sizes multiply past a
    /// million.
    #[inline]
    fn trace_unions_or_intersections_too_large(&self, source: TypeId, target: TypeId) {
        if self.st.tracer.is_some() {
            self.trace_large_union_product(source, target);
        }
    }

    #[inline(never)]
    fn trace_large_union_product(&self, source: TypeId, target: TypeId) {
        let both = TypeFlags::UNION.bits() | TypeFlags::INTERSECTION.bits();
        if self.flags(source).bits() & both == 0 || self.flags(target).bits() & both == 0 {
            return;
        }
        if self.st.tables.object_flags_of(source).bits()
            & self.st.tables.object_flags_of(target).bits()
            & ObjectFlags::PRIMITIVE_UNION.bits()
            != 0
        {
            return;
        }
        let source_size = self.union_member_count(source);
        let target_size = self.union_member_count(target);
        if source_size.saturating_mul(target_size) > 1_000_000 {
            self.st
                .trace_instant("traceUnionsOrIntersectionsTooLarge_DepthLimit", || {
                    tsc_types::tracing::Args::new()
                        .with("sourceId", crate::tracing::trace_type_id(source))
                        .with("sourceSize", source_size)
                        .with("targetId", crate::tracing::trace_type_id(target))
                        .with("targetSize", target_size)
                });
        }
    }

    /// tsrs-native: owned result of checkTypeRelatedTo's fresh-overflow
    /// branch (64872-64890), shared by verdict and diagnostic entry points.
    #[inline]
    fn overflow_error_output(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<RelationErrorOutput>> {
        if !self.work.overflow {
            return Ok(None);
        }
        self.fresh_overflow_error(source, target).map(Some)
    }

    // The full diagnostic and trace frame is needed only on a new
    // complexity overflow. Replaying a cached failure does not enter it.
    #[cold]
    #[inline(never)]
    fn fresh_overflow_error(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<RelationErrorOutput> {
        // tsgo (relater.go:371-381): the only overflow left is the
        // complexity budget; 100 levels of nesting end in Maybe.
        let (depth, target_depth) = (self.work.source_depth, self.work.target_depth);
        self.st.trace_instant("checkTypeRelatedTo_DepthLimit", || {
            relation_trace_args(source, target)
                .with("depth", depth)
                .with("targetDepth", target_depth)
        });
        let overflow_bits = RelationComparisonResult::COMPLEXITY_OVERFLOW;
        let message = &diagnostics::Excessive_complexity_comparing_types_0_and_1;
        let id = self.st.canonical_relation_key(
            source,
            target,
            IntersectionState::NONE,
            self.relation,
            /*ignore_constraints*/ false,
        )?;
        perf::bump(PerfCounter::RelationSets);
        self.st.relations.cache_mut(self.relation).insert_canonical(
            id,
            RelationComparisonResult::from_bits(
                RelationComparisonResult::FAILED.bits() | overflow_bits.bits(),
            ),
        );
        let source_text = self.st.type_to_string(source)?;
        let target_text = self.st.type_to_string(target)?;
        Ok(RelationErrorOutput {
            message: MessageChain::new_js(message, &[source_text, target_text]),
            related: Vec::new(),
            error_node: self.error_state.error_node.or(self.st.current_node),
            used_containing_message_chain: false,
        })
    }

    /// tsrs-native: relation-frame projection for tsc's direct
    /// `type.flags` property access.
    pub(crate) fn flags(&self, ty: TypeId) -> TypeFlags {
        self.st.tables.flags_of(ty)
    }

    /// tsrs-native: owned-list projection for tsc's direct
    /// union/intersection `type.types` property access.
    /// containsType over a member list kept in this checker's order.
    pub(crate) fn contains_type_ordered(&self, types: &[TypeId], ty: TypeId) -> bool {
        // Content order breaks ties by ID. Absence proves a miss even when
        // the current order would fail to find a present member.
        if self.st.stable_type_ordering && types.len() <= 8 && !types.contains(&ty) {
            return false;
        }
        let ctx = crate::type_order::order_ctx!(self.st);
        tsc_types::type_order::contains_type(&self.st.tables, ctx.order(), types, ty)
    }

    /// The stored members of a union or intersection. Interned member
    /// lists never change; mutating loops read one item at a time by index.
    pub(crate) fn union_members(&self, ty: TypeId) -> &[TypeId] {
        self.st.tables.members_of(ty)
    }

    /// How many members a union or intersection has (no copy).
    pub(crate) fn union_member_count(&self, ty: TypeId) -> usize {
        self.st.tables.members_of(ty).len()
    }

    fn is_simple_type_related_to_with_reporting(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
    ) -> CheckResult<bool> {
        // tsgo relater.go:2640-2641 passes an optional error reporter.
        // Keep diagnostics with the relater while returning only the boolean.
        let mut enum_error = None;
        let related = self.st.simple_type_relation(
            source,
            target,
            self.relation,
            report_errors.then_some(&mut enum_error),
        )?;
        if let Some(error) = enum_error {
            self.report_enum_relation_error(error)?;
        }
        Ok(related)
    }

    /// tsc-port: isRelatedTo @6.0.3
    /// tsc-hash: 47404a0f4ae9f5c59d0f972b7e338adbd1a9cbb8419eae7187f6415cd1d68fd5
    /// tsc-span: _tsc.js:65147-65247
    ///
    /// Occurrences 2 and 3 of the comparable reversed-simple rule live
    /// here: the object-vs-primitive entry (65150) and the
    /// post-normalization simple check (65197). The excess-property
    /// and weak-type checks live HERE (65199/65208), before
    /// union/intersection dispatch — NOT in propertiesRelatedTo.
    pub(crate) fn is_related_to(
        &mut self,
        original_source: TypeId,
        original_target: TypeId,
        recursion_flags: RecursionFlags,
        report_errors: bool,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        self.is_related_to_with_head(
            original_source,
            original_target,
            recursion_flags,
            report_errors,
            None,
            intersection_state,
        )
    }

    /// tsc-port: isRelatedTo @6.0.3
    /// tsc-hash: 47404a0f4ae9f5c59d0f972b7e338adbd1a9cbb8419eae7187f6415cd1d68fd5
    /// tsc-span: _tsc.js:65147-65247
    #[inline]
    fn is_related_to_with_head(
        &mut self,
        original_source: TypeId,
        original_target: TypeId,
        recursion_flags: RecursionFlags,
        report_errors: bool,
        head_message: Option<&'static DiagnosticMessage>,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        self.st.count_relation_visit();
        if original_source == original_target {
            return Ok(Ternary::TRUE);
        }
        self.relate_distinct_types(
            original_source,
            original_target,
            recursion_flags,
            report_errors,
            head_message,
            intersection_state,
        )
    }

    // Keep the identity probe out of the full relation's stack frame.
    #[inline(never)]
    fn relate_distinct_types(
        &mut self,
        original_source: TypeId,
        original_target: TypeId,
        recursion_flags: RecursionFlags,
        report_errors: bool,
        head_message: Option<&'static DiagnosticMessage>,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        if self.flags(original_source).intersects(TypeFlags::OBJECT)
            && self.flags(original_target).intersects(TypeFlags::PRIMITIVE)
        {
            if (self.relation == RelationKind::Comparable
                && !self.flags(original_target).intersects(TypeFlags::NEVER)
                && self.is_simple_type_related_to_with_reporting(
                    original_target,
                    original_source,
                    /*report_errors*/ false,
                )?)
                || self.is_simple_type_related_to_with_reporting(
                    original_source,
                    original_target,
                    report_errors,
                )?
            {
                return Ok(Ternary::TRUE);
            }
            if report_errors {
                self.report_error_results(
                    original_source,
                    original_target,
                    original_source,
                    original_target,
                    head_message,
                )?;
            }
            return Ok(Ternary::FALSE);
        }
        let source = self
            .st
            .get_normalized_type(original_source, /*writing*/ false)?;
        let mut target = self
            .st
            .get_normalized_type(original_target, /*writing*/ true)?;
        if source == target {
            return Ok(Ternary::TRUE);
        }
        if self.relation == RelationKind::Identity {
            if self.flags(source) != self.flags(target) {
                return Ok(Ternary::FALSE);
            }
            if self.flags(source).intersects(TypeFlags::SINGLETON) {
                return Ok(Ternary::TRUE);
            }
            self.trace_unions_or_intersections_too_large(source, target);
            return self.recursive_type_related_to(
                source,
                target,
                /*report_errors*/ false,
                IntersectionState::NONE,
                recursion_flags,
            );
        }
        // Type-parameter-equals-constraint fast path (tsgo
        // relater.go:2668-2675): `getConstraintOfType` resolves the
        // parameter's base constraint, and that resolution has an effect
        // of its own — a parameter whose constraint is being computed
        // higher on the resolution stack marks that computation circular
        // (the substitution `P & object` of a distributive conditional
        // type instantiated with an `infer P` compares `P` with `object`
        // while `P`'s constraint is being inferred). The port read only
        // the inline constraint of tables-synthesized parameters here, so
        // the path never fired for a declared parameter.
        if self.flags(source).intersects(TypeFlags::TYPE_PARAMETER)
            && self.st.get_constraint_of_type(source)? == Some(target)
        {
            return Ok(Ternary::TRUE);
        }
        if self
            .flags(source)
            .intersects(TypeFlags::DEFINITELY_NON_NULLABLE)
            && self.flags(target).intersects(TypeFlags::UNION)
        {
            let types = self.union_members(target);
            let candidate =
                if types.len() == 2 && self.flags(types[0]).intersects(TypeFlags::NULLABLE) {
                    Some(types[1])
                } else if types.len() == 3
                    && self.flags(types[0]).intersects(TypeFlags::NULLABLE)
                    && self.flags(types[1]).intersects(TypeFlags::NULLABLE)
                {
                    Some(types[2])
                } else {
                    None
                };
            if let Some(candidate) = candidate {
                if !self.flags(candidate).intersects(TypeFlags::NULLABLE) {
                    target = self.st.get_normalized_type(candidate, /*writing*/ true)?;
                    if source == target {
                        return Ok(Ternary::TRUE);
                    }
                }
            }
        }
        if (self.relation == RelationKind::Comparable
            && !self.flags(target).intersects(TypeFlags::NEVER)
            && self.is_simple_type_related_to_with_reporting(
                target, source, /*report_errors*/ false,
            )?)
            || self.is_simple_type_related_to_with_reporting(source, target, report_errors)?
        {
            return Ok(Ternary::TRUE);
        }
        if self
            .flags(source)
            .intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE)
            || self
                .flags(target)
                .intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE)
        {
            let is_performing_excess_property_checks = !intersection_state
                .intersects(IntersectionState::TARGET)
                && self.st.is_object_literal_type(source)
                && self
                    .st
                    .tables
                    .object_flags_of(source)
                    .intersects(ObjectFlags::FRESH_LITERAL);
            if is_performing_excess_property_checks
                && self.has_excess_properties(source, target, report_errors)?
            {
                if report_errors {
                    // 65202-65204: discriminant incompatibility
                    // contributes its 2326/inner relation first;
                    // the current normalized relation level then
                    // supplies the kept outer head. An aliased
                    // original target is the sole display restore.
                    let report_target = if self.st.tables.alias_symbol(original_target).is_some() {
                        original_target
                    } else {
                        target
                    };
                    self.report_relation_error(head_message, source, report_target)?;
                }
                return Ok(Ternary::FALSE);
            }
            let is_performing_common_property_checks = (self.relation != RelationKind::Comparable
                || self.st.is_unit_type(source))
                && !intersection_state.intersects(IntersectionState::TARGET)
                && self.flags(source).intersects(TypeFlags::from_bits(
                    TypeFlags::PRIMITIVE.bits()
                        | TypeFlags::OBJECT.bits()
                        | TypeFlags::INTERSECTION.bits(),
                ))
                && source != self.st.global_object_type()?
                && self.flags(target).intersects(TypeFlags::from_bits(
                    TypeFlags::OBJECT.bits() | TypeFlags::INTERSECTION.bits(),
                ))
                && self.st.is_weak_type(target)?
                && (!self.st.get_properties_of_type(source)?.is_empty()
                    || self.st.type_has_call_or_construct_signatures(source)?);
            if is_performing_common_property_checks
                && !self.st.has_common_properties(source, target)?
            {
                if report_errors {
                    self.report_no_common_properties_error(
                        original_source,
                        original_target,
                        source,
                        target,
                    )?;
                }
                return Ok(Ternary::FALSE);
            }
            self.trace_unions_or_intersections_too_large(source, target);
            let skip_caching = (self.flags(source).intersects(TypeFlags::UNION)
                && self.union_member_count(source) < 4
                && !self.flags(target).intersects(TypeFlags::UNION))
                || (self.flags(target).intersects(TypeFlags::UNION)
                    && self.union_member_count(target) < 4
                    && !self
                        .flags(source)
                        .intersects(TypeFlags::STRUCTURED_OR_INSTANTIABLE));
            let result = if skip_caching {
                self.union_or_intersection_related_to(
                    source,
                    target,
                    report_errors,
                    intersection_state,
                )?
            } else {
                self.recursive_type_related_to(
                    source,
                    target,
                    report_errors,
                    intersection_state,
                    recursion_flags,
                )?
            };
            if is_true(result) {
                return Ok(result);
            }
        }
        if report_errors {
            self.report_error_results(
                original_source,
                original_target,
                source,
                target,
                head_message,
            )?;
        }
        Ok(Ternary::FALSE)
    }

    /// tsgo: Relater.reportError (relater.go:4864-4910)
    pub(crate) fn report_error(
        &mut self,
        message: &'static DiagnosticMessage,
        args: Vec<String>,
    ) -> CheckResult<()> {
        self.report_error_js(message, args.into_iter().map(JsString::from).collect())
    }

    /// tsgo: Relater.reportError (relater.go:4864-4910)
    ///
    /// A property incompatibility is suppressed under an excess-property
    /// row, folded with a signature return-type marker two rows down
    /// into "The types returned by 'x(...)'", and folded with a property
    /// incompatibility two rows down into a dotted name ("The types of
    /// 'x.y'"). The marker rows themselves stay in the chain and are
    /// elided from the diagnostic.
    pub(crate) fn report_error_js(
        &mut self,
        message: &'static DiagnosticMessage,
        mut args: Vec<JsString>,
    ) -> CheckResult<()> {
        let mut message = message;
        if std::ptr::eq(message, &diagnostics::Types_of_property_0_are_incompatible) {
            if self
                .chain_message(0)
                .is_some_and(is_excess_property_message)
            {
                return Ok(());
            }
            let property = property_name_arg(args.first());
            let returned = self.chain_message(1).and_then(|marker| {
                let (construct, suffix) = if std::ptr::eq(
                    marker,
                    &diagnostics::Call_signatures_with_no_arguments_have_incompatible_return_types_0_and_1,
                ) {
                    (false, "()")
                } else if std::ptr::eq(
                    marker,
                    &diagnostics::Construct_signatures_with_no_arguments_have_incompatible_return_types_0_and_1,
                ) {
                    (true, "()")
                } else if std::ptr::eq(
                    marker,
                    &diagnostics::Call_signature_return_types_0_and_1_are_incompatible,
                ) {
                    (false, "(...)")
                } else if std::ptr::eq(
                    marker,
                    &diagnostics::Construct_signature_return_types_0_and_1_are_incompatible,
                ) {
                    (true, "(...)")
                } else {
                    return None;
                };
                let mut arg = JsString::from(if construct { "new " } else { "" });
                arg.push_js(property.as_js());
                arg.push_str(suffix);
                Some(arg)
            });
            if let Some(arg) = returned {
                message =
                    &diagnostics::The_types_returned_by_0_are_incompatible_between_these_types;
                args = vec![arg];
                self.pop_chain(2);
            }
            let folds_property = self.chain_message(1).is_some_and(|next| {
                std::ptr::eq(next, &diagnostics::Types_of_property_0_are_incompatible)
                    || std::ptr::eq(
                        next,
                        &diagnostics::The_types_of_0_are_incompatible_between_these_types,
                    )
                    || std::ptr::eq(
                        next,
                        &diagnostics::The_types_returned_by_0_are_incompatible_between_these_types,
                    )
            });
            if folds_property {
                let head = property_name_arg(args.first());
                let tail = property_name_arg(self.chain_args(1).first());
                let arg = add_to_dotted_name(head, &tail);
                self.pop_chain(2);
                if std::ptr::eq(message, &diagnostics::Types_of_property_0_are_incompatible) {
                    message = &diagnostics::The_types_of_0_are_incompatible_between_these_types;
                }
                return self.report_error_js(message, vec![arg]);
            }
        }
        self.push_chain(message, args);
        Ok(())
    }

    /// tsgo: Relater.getChainMessage (relater.go:4934-4948)
    fn chain_message(&self, index: usize) -> Option<&'static DiagnosticMessage> {
        self.chain_entry(index).map(|entry| entry.message)
    }

    fn chain_args(&self, index: usize) -> &[JsString] {
        self.chain_entry(index).map_or(&[], |entry| &entry.args)
    }

    fn chain_entry(&self, index: usize) -> Option<&ErrorChainEntry> {
        let mut entry = self.error_state.error_chain.as_deref();
        for _ in 0..index {
            entry = entry?.next.as_deref();
        }
        entry
    }

    fn push_chain(&mut self, message: &'static DiagnosticMessage, args: Vec<JsString>) {
        let next = self.error_state.error_chain.take();
        self.error_state.error_chain = Some(Rc::new(ErrorChainEntry {
            next,
            message,
            args,
        }));
        self.error_state.error_info_revision = self.error_state.error_info_revision.wrapping_add(1);
    }

    /// `r.errorChain = r.errorChain.next.next` and its siblings.
    fn pop_chain(&mut self, count: usize) {
        for _ in 0..count {
            self.error_state.error_chain = self
                .error_state
                .error_chain
                .as_ref()
                .and_then(|entry| entry.next.clone());
        }
        self.error_state.error_info_revision = self.error_state.error_info_revision.wrapping_add(1);
    }

    /// tsc-port: isRelatedTo.commonPropertyDiagnostic @6.0.3
    /// tsc-hash: cd9a14d4a382b328bf0cebba997739e27e3cf76e23cb462d0af6bf340c7cc69d
    /// tsc-span: _tsc.js:65208-65235
    ///
    /// This row belongs to the recursive relation frame. In particular, a
    /// weak-type failure reached while comparing property types must remain
    /// in `errorInfo`; the enclosing property comparison then prepends its
    /// 2326 incompatibility row and the outer assignment prepends 2322.
    /// Reconstructing 2559 only at the top-level checker boundary loses that
    /// leaf.
    fn report_no_common_properties_error(
        &mut self,
        original_source: TypeId,
        original_target: TypeId,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<()> {
        let display_source = if self.st.tables.alias_symbol(original_source).is_some() {
            original_source
        } else {
            source
        };
        let display_target = if self.st.tables.alias_symbol(original_target).is_some() {
            original_target
        } else {
            target
        };
        let source_text = self
            .st
            .type_to_string_with_error_enclosing(display_source)?;
        let target_text = self
            .st
            .type_to_string_with_error_enclosing(display_target)?;

        let mut callable_face = false;
        for kind in [
            crate::state::SignatureKind::Call,
            crate::state::SignatureKind::Construct,
        ] {
            let signatures = self.st.get_signatures_of_type(source, kind)?;
            let Some(&first) = signatures.first() else {
                continue;
            };
            let return_type = self.st.get_return_type_of_signature(first)?;
            if is_true(self.is_related_to(
                return_type,
                target,
                RecursionFlags::SOURCE,
                /*report_errors*/ false,
                IntersectionState::NONE,
            )?) {
                callable_face = true;
                break;
            }
        }
        self.report_error_js(
            if callable_face {
                &diagnostics::Value_of_type_0_has_no_properties_in_common_with_type_1_Did_you_mean_to_call_it
            } else {
                &diagnostics::Type_0_has_no_properties_in_common_with_type_1
            },
            vec![(source_text), (target_text)],
        )
    }

    fn report_enum_relation_error(&mut self, error: EnumRelationError) -> CheckResult<()> {
        match error {
            EnumRelationError::MissingMember {
                source_member,
                target_enum,
            } => {
                let target_type = self.st.get_declared_type_of_symbol(target_enum)?;
                let target_text = self.st.get_type_name_for_error_display(target_type)?;
                self.report_error_js(
                    &diagnostics::Property_0_is_missing_in_type_1,
                    vec![self.st.symbol_display_name(source_member), target_text],
                )?;
            }
            EnumRelationError::MismatchedMemberValue {
                target_enum,
                target_member,
                expected,
                given,
            } => {
                self.report_error_js(
                    &diagnostics::Each_declaration_of_0_1_differs_in_its_value_where_2_was_expected_but_3_was_given,
                    vec![
                        self.st.symbol_display_name(target_enum),
                        self.st.symbol_display_name(target_member),
                        enum_relation_value_text(&expected),
                        enum_relation_value_text(&given),
                    ],
                )?;
            }
            EnumRelationError::StringVsUnknownNumeric {
                target_enum,
                target_member,
                known_string,
            } => {
                self.report_error_js(
                    &diagnostics::One_value_of_0_1_is_the_string_2_and_the_other_is_assumed_to_be_an_unknown_numeric_value,
                    vec![
                        self.st.symbol_display_name(target_enum),
                        self.st.symbol_display_name(target_member),
                        enum_relation_value_text(&EvalValue::Str(known_string)),
                    ],
                )?;
            }
        }
        Ok(())
    }

    /// tsc-port: captureErrorCalculationState/resetErrorInfo @6.0.3
    /// tsc-hash: 88eb6cf35409a050372d39711513487a39760cde3bd86ffb4e41165b28677c64
    /// tsc-span: _tsc.js:64925-64941
    pub(crate) fn capture_error_calculation_state(&self) -> RelationErrorState {
        self.error_state.clone()
    }

    /// Capture tsgo's nullable `errorChain` value together with the
    /// owned revision token: an empty chain is tsgo's nil.
    /// tsrs-native: Option-valued projection of the owned relation-error state.
    pub(crate) fn capture_current_error_info(&self) -> Option<RelationErrorState> {
        self.error_state
            .error_chain
            .is_some()
            .then(|| self.error_state.clone())
    }

    /// tsrs-native: owned-state restore for tsc's closure-local
    /// resetErrorInfo assignment sequence.
    pub(crate) fn reset_error_info(&mut self, saved: &RelationErrorState) {
        self.error_state = saved.clone();
    }

    /// tsrs-native: revision-token equivalent of tsc's errorInfo
    /// object-identity comparison.
    pub(crate) fn has_same_error_info(&self, saved: &RelationErrorState) -> bool {
        self.error_state.error_info_revision == saved.error_info_revision
    }

    /// `countMessageChainBreadth` and the indexed-access retry's
    /// shallower-chain selection. tsc compares every node in the
    /// original componentwise failure with every node in the
    /// constraint-retry failure and keeps the original on ties.
    ///
    /// tsc-port: structuredTypeRelatedToWorker @6.0.3
    /// tsc-hash: 5345a387db70bb2a21b2012657fdc5096d8f3937d986fec396b191cbcaa4e679
    /// tsc-span: _tsc.js:66164-66207
    pub(crate) fn select_shallower_indexed_access_error_info(
        &mut self,
        original: &RelationErrorState,
    ) {
        if let Some(selected) = indexed_access_error_info_selection(original, &self.error_state) {
            let error_chain = selected.error_chain.clone();
            let revision = selected.error_info_revision;
            self.error_state.error_chain = error_chain;
            self.error_state.error_info_revision = revision;
        }
    }

    /// `errorInfo = originalErrorInfo || errorInfo ||
    /// saveErrorInfo.errorInfo` at the end of the invariant variance
    /// fallback. tsc restores only the chain here, not the other
    /// captured error-calculation fields.
    ///
    /// tsc-port: structuredTypeRelatedToWorker @6.0.3
    /// tsc-hash: 195842bf8de93b6709fb8223a82cda92b24af29ad7c85dbddf4d6c0d03c5a853
    /// tsc-span: _tsc.js:66446-66471
    ///
    /// tsrs-native: owned-chain projection of tsc's direct errorInfo
    /// fallback assignment.
    pub(crate) fn restore_variance_error_info(
        &mut self,
        original: Option<&RelationErrorState>,
        saved: &RelationErrorState,
    ) {
        let selected = variance_error_info_selection(original, &self.error_state, saved);
        let error_chain = selected.error_chain.clone();
        let revision = selected.error_info_revision;
        self.error_state.error_chain = error_chain;
        self.error_state.error_info_revision = revision;
    }

    /// tsc-port: associateRelatedInfo @6.0.3
    /// tsc-hash: bc1b1569bdd899799ee9342731376814b5bc2cafa3b6f9653778aeb73b7e1c50
    /// tsc-span: _tsc.js:65047-65055
    pub(crate) fn associate_related_info(&mut self, info: RelatedInfo) {
        let related = self
            .error_state
            .related_info
            .get_or_insert_with(|| Rc::new(Vec::new()));
        Rc::make_mut(related).push(info);
    }

    /// tsc-port: reportRelationError @6.0.3
    /// tsc-hash: 45dea8d9b67f23646ebfaf1715763d15c020dc9530e26760e6352e2f3be75fcd
    /// tsc-span: _tsc.js:65064-65135
    ///
    /// tsgo: Relater.reportRelationError (relater.go:4783-4862).
    fn report_relation_error(
        &mut self,
        mut message: Option<&'static DiagnosticMessage>,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<()> {
        let mut source_text = self.st.type_to_string_with_error_enclosing(source)?;
        let mut target_text = self.st.type_to_string_with_error_enclosing(target)?;
        if source_text == target_text {
            source_text = self.st.get_type_name_for_error_display(source)?;
            target_text = self.st.get_type_name_for_error_display(target)?;
        }
        let mut generalized_source = source;
        let mut generalized_source_text = source_text.clone();
        if !self.flags(target).intersects(TypeFlags::NEVER)
            && self.st.is_literal_type(source)
            && !self.st.type_could_have_top_level_singleton_types(target)?
        {
            generalized_source = self.st.get_base_type_of_literal_type(source)?;
            generalized_source_text = self
                .st
                .get_type_name_for_error_display(generalized_source)?;
        }

        let target_flags = match self.st.tables.type_of(target).data {
            TypeData::IndexedAccess { object_type, .. }
                if !self.flags(source).intersects(TypeFlags::INDEXED_ACCESS) =>
            {
                self.flags(object_type)
            }
            _ => self.flags(target),
        };
        if target_flags.intersects(TypeFlags::TYPE_PARAMETER)
            && target != self.st.marker_super_type_for_check
            && target != self.st.marker_sub_type_for_check
        {
            let constraint = self.st.get_base_constraint_of_type(target)?;
            // tsgo (relater.go:4802-4804): a distributed type parameter
            // explains a source assignable to its original.
            let distributed_original = match self.st.tables.type_of(target).data {
                TypeData::TypeParameter {
                    is_distributed: true,
                    constraint: Some(original),
                    ..
                } => Some(original),
                _ => None,
            };
            let only_assignable_to_original = match distributed_original {
                Some(original) => self
                    .st
                    .is_type_assignable_to(generalized_source, original)?,
                None => false,
            };
            let mut needs_original_source = false;
            let assignable_to_constraint = if only_assignable_to_original {
                false
            } else if let Some(constraint) = constraint {
                if self
                    .st
                    .is_type_assignable_to(generalized_source, constraint)?
                {
                    true
                } else if self.st.is_type_assignable_to(source, constraint)? {
                    needs_original_source = true;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if only_assignable_to_original {
                self.report_error_js(
                    &diagnostics::_0_is_only_assignable_to_the_non_distributed_1_but_1_has_been_distributed_here,
                    vec![generalized_source_text.clone(), target_text.clone()],
                )?;
            } else if assignable_to_constraint {
                let constraint_text = self.st.type_to_string_with_error_enclosing(
                    constraint.expect("successful constraint relation has a constraint"),
                )?;
                self.report_error_js(
                    &diagnostics::_0_is_assignable_to_the_constraint_of_type_1_but_1_could_be_instantiated_with_a_different_subtype_of_constraint_2,
                    vec![(if needs_original_source {
                            source_text.clone()
                        } else {
                            generalized_source_text.clone()
                        }), (target_text.clone()), (constraint_text)],
                )?;
            } else {
                // `r.errorChain = nil // Only report this error once`
                self.error_state.error_chain = None;
                self.error_state.error_info_revision =
                    self.error_state.error_info_revision.wrapping_add(1);
                self.report_error_js(
                    &diagnostics::_0_could_be_instantiated_with_an_arbitrary_type_which_could_be_unrelated_to_1,
                    vec![(target_text.clone()), (generalized_source_text.clone())],
                )?;
            }
        }

        if message.is_none() {
            message = Some(if self.relation == RelationKind::Comparable {
                &diagnostics::Type_0_is_not_comparable_to_type_1
            } else if source_text == target_text {
                &diagnostics::Type_0_is_not_assignable_to_type_1_Two_different_types_with_this_name_exist_but_they_are_unrelated
            } else if self.st.options.exact_optional_property_types == Some(true)
                && self
                    .st
                    .has_exact_optional_unassignable_properties(source, target)?
            {
                &diagnostics::Type_0_is_not_assignable_to_type_1_with_exactOptionalPropertyTypes_true_Consider_adding_undefined_to_the_types_of_the_target_s_properties
            } else {
                if self.flags(source).intersects(TypeFlags::STRING_LITERAL)
                    && self.flags(target).intersects(TypeFlags::UNION)
                {
                    if let Some(suggested_type) = self
                        .st
                        .get_suggested_type_for_nonexistent_string_literal_type(source, target)
                    {
                        let suggested_text = self.st.type_to_string(suggested_type)?;
                        self.report_error_js(
                            &diagnostics::Type_0_is_not_assignable_to_type_1_Did_you_mean_2,
                            vec![(generalized_source_text), (target_text), (suggested_text)],
                        )?;
                        return Ok(());
                    }
                }
                &diagnostics::Type_0_is_not_assignable_to_type_1
            });
        } else if message.is_some_and(|message| {
            message.code
                == diagnostics::Argument_of_type_0_is_not_assignable_to_parameter_of_type_1.code
        }) && self.st.options.exact_optional_property_types == Some(true)
            && self
                .st
                .has_exact_optional_unassignable_properties(source, target)?
        {
            // relater.go:4832: the argument head names the option, judged
            // on the types the report shows (an optional parameter's
            // `| undefined` already removed).
            message = Some(&diagnostics::Argument_of_type_0_is_not_assignable_to_parameter_of_type_1_with_exactOptionalPropertyTypes_true_Consider_adding_undefined_to_the_types_of_the_target_s_properties);
        }
        let message = message.expect("relation error has a selected head");
        if self.chain_head_suppresses_relation_head(message, &generalized_source_text, &target_text)
        {
            return Ok(());
        }
        self.report_error_js(message, vec![(generalized_source_text), (target_text)])?;
        Ok(())
    }

    /// tsgo-port: Relater.reportRelationError @7.1 (relater.go:4835-4860),
    /// the suppression switch before its final `reportError`.
    ///
    /// TypeScript 7.1 reports a relation failure by the row that names
    /// it when that row sits directly under the head: an excess-property
    /// row always, and a missing-property row (2741, 2739, 2740), a
    /// readonly-versus-mutable row (4104) or an excessive-complexity
    /// row (2859) for the same source and target. The head is dropped
    /// even when it is an explicit head message such as 2345 (argument),
    /// 2344 (constraint), 1360 (satisfies) or 2684 (this context).
    /// Conversion and interface-implementation heads keep their
    /// missing-property detail beneath them. The comparison is on the
    /// row's arguments, so a row that names another pair (the
    /// single-base substitute, an apparent type, a constituent) leaves
    /// the head in place.
    fn chain_head_suppresses_relation_head(
        &self,
        message: &'static DiagnosticMessage,
        source_text: &JsString,
        target_text: &JsString,
    ) -> bool {
        let Some(head) = self.chain_message(0) else {
            return false;
        };
        if is_excess_property_message(head) {
            return true;
        }
        let args = self.chain_args(0);
        let arg_is = |index: usize, expected: &JsString| args.get(index) == Some(expected);
        let code = head.code;
        if code == diagnostics::Excessive_complexity_comparing_types_0_and_1.code
            || code
                == diagnostics::The_type_0_is_readonly_and_cannot_be_assigned_to_the_mutable_type_1
                    .code
        {
            return arg_is(0, source_text) && arg_is(1, target_text);
        }
        if is_conversion_or_interface_implementation_message(message) {
            return false;
        }
        if code == diagnostics::Property_0_is_missing_in_type_1_but_required_in_type_2.code {
            return arg_is(1, source_text) && arg_is(2, target_text);
        }
        if code == diagnostics::Type_0_is_missing_the_following_properties_from_type_1_2.code
            || code
                == diagnostics::Type_0_is_missing_the_following_properties_from_type_1_2_and_3_more
                    .code
        {
            return arg_is(0, source_text) && arg_is(1, target_text);
        }
        false
    }

    /// tsc-port: tryElaborateErrorsForPrimitivesAndObjects @6.0.3
    /// tsc-hash: adbeaf9ce607ce3df0b6799a99a3f5ee7a84ae09004a28e40d85f12d2bc878e7
    /// tsc-span: _tsc.js:65116-65122
    fn try_elaborate_errors_for_primitives_and_objects(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<()> {
        let source_text = self.st.type_to_string_with_error_enclosing(source)?;
        let target_text = self.st.type_to_string_with_error_enclosing(target)?;
        let string_type = self.st.tables.intrinsics.string;
        let number_type = self.st.tables.intrinsics.number;
        let boolean_type = self.st.tables.intrinsics.boolean;
        let es_symbol_type = self.st.tables.intrinsics.es_symbol;
        let wrapper_to_primitive = source == self.st.global_string_type()? && target == string_type
            || source == self.st.global_number_type()? && target == number_type
            || source == self.st.global_boolean_type()? && target == boolean_type
            || source == self.st.global_es_symbol_type()? && target == es_symbol_type;
        if wrapper_to_primitive {
            self.report_error_js(
                &diagnostics::_0_is_a_primitive_but_1_is_a_wrapper_object_Prefer_using_0_when_possible,
                vec![(target_text), (source_text)],
            )?;
        }
        Ok(())
    }

    /// tsc-port: reportErrorResults @6.0.3
    /// tsc-hash: 18a0d61d9350e78cbeb8b2d70f425a892ab9fabe200309c353e1413ac5b5cef7
    /// tsc-span: _tsc.js:65248-65346
    fn report_error_results(
        &mut self,
        original_source: TypeId,
        original_target: TypeId,
        mut source: TypeId,
        mut target: TypeId,
        head_message: Option<&'static DiagnosticMessage>,
    ) -> CheckResult<()> {
        let source_has_base = self
            .st
            .get_single_base_for_non_augmenting_subtype(original_source)?
            .is_some();
        let target_has_base = self
            .st
            .get_single_base_for_non_augmenting_subtype(original_target)?
            .is_some();
        if self.st.tables.alias_symbol(original_source).is_some() || source_has_base {
            source = original_source;
        }
        if self.st.tables.alias_symbol(original_target).is_some() || target_has_base {
            target = original_target;
        }
        if self.flags(source).intersects(TypeFlags::OBJECT)
            && self.flags(target).intersects(TypeFlags::OBJECT)
        {
            self.try_elaborate_array_like_errors(source, target, true)?;
        }
        let suppress_jsx_intersection_head = if self
            .st
            .tables
            .object_flags_of(source)
            .intersects(ObjectFlags::JSX_ATTRIBUTES)
            && self.flags(target).intersects(TypeFlags::INTERSECTION)
        {
            match self.error_state.error_node {
                Some(error_node) => self
                    .st
                    .jsx_intersection_contains_intrinsic_attributes(target, error_node)?,
                None => false,
            }
        } else {
            false
        };
        if self.flags(source).intersects(TypeFlags::OBJECT)
            && self.flags(target).intersects(TypeFlags::PRIMITIVE)
        {
            self.try_elaborate_errors_for_primitives_and_objects(source, target)?;
        } else if self.st.tables.type_of(source).symbol.is_some()
            && self.flags(source).intersects(TypeFlags::OBJECT)
            && source == self.st.global_object_type()?
        {
            self.report_error(
                &diagnostics::The_Object_type_is_assignable_to_very_few_other_types_Did_you_mean_to_use_the_any_type_instead,
                vec![],
            )?;
        } else if suppress_jsx_intersection_head {
            // reportErrorResults returns here: the intrinsic constituent's
            // 2741/2739 detail is the complete diagnostic.
            return Ok(());
        } else if let Some((message, args)) =
            self.st.never_intersection_row_parts(original_target)?
        {
            self.report_error_js(message, args)?;
        }
        // tsgo's reportErrorResults (relater.go:4737-4782) always reaches
        // reportRelationError, which drops the head only under the rows its
        // suppression switch names (`chain_head_suppresses_relation_head`).
        self.report_relation_error(head_message, source, target)?;
        self.associate_missing_type_parameter_constraint_related(source, target)
    }

    /// reportErrorResults (relater.go:4773-4780): after the relation head is
    /// materialized, suggest a constraint only when substituting a
    /// clone of the unconstrained source parameter into the target
    /// produces a non-circular base constraint.
    fn associate_missing_type_parameter_constraint_related(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<()> {
        if !self.flags(source).intersects(TypeFlags::TYPE_PARAMETER) {
            return Ok(());
        }
        let declaration = self.st.tables.type_of(source).symbol.and_then(|symbol| {
            self.st
                .binder
                .symbol(symbol)
                .declarations()
                .first()
                .copied()
        });
        let Some(declaration) = declaration else {
            return Ok(());
        };
        if self.st.get_constraint_of_type(source)?.is_some() {
            return Ok(());
        }

        let synthetic_parameter = self.st.clone_type_parameter(source);
        let mapper = self.st.make_unary_type_mapper(source, synthetic_parameter);
        let synthetic_constraint = self.st.instantiate_type(target, Some(mapper))?;
        self.st
            .set_cloned_type_parameter_constraint(synthetic_parameter, synthetic_constraint);
        if !self
            .st
            .has_non_circular_base_constraint(synthetic_parameter)?
        {
            return Ok(());
        }

        // tsgo prints the target without an enclosing declaration
        // (relater.go:4777), so a written annotation is not reused.
        let target_text = self.st.type_to_string(target)?;
        let related = self.st.related_info_for_node_js(
            declaration,
            &diagnostics::This_type_parameter_might_need_an_extends_0_constraint,
            &[(&target_text).into()],
        );
        self.associate_related_info(related);
        Ok(())
    }

    /// tsc-port: hasExcessProperties @6.0.3
    /// tsc-hash: 2feb57fb3012195ec298b8373aae179205e425727845272eac7ef6231ed69cc7
    /// tsc-span: _tsc.js:65347-65410
    ///
    /// tsc-port: shouldCheckAsExcessProperty @6.0.3
    /// tsc-hash: c8dc3058980bc1ec2f14c28bd887a86aa6b6419cef8d42dbebc1728006d1ec6d
    /// tsc-span: _tsc.js:65411-65413
    ///
    /// The subset-of head consults the synthesized empty anonymous
    /// type where tsc reads globalObjectType (an M3 noLib-probe
    /// stand-in that outlived M4 lib loading — the "until M4"
    /// justification lapsed). JSX attribute sources preserve tsc's
    /// empty-target exception and hyphenated-name exemption in both
    /// excess and common-property checks.
    fn has_excess_properties(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
    ) -> CheckResult<bool> {
        Ok(!matches!(
            self.excess_properties_worker(source, target, report_errors, None)?,
            ExcessPropertyOutcome::None
        ))
    }

    /// tsc-port: hasExcessProperties @6.0.3 (verdict/report worker)
    /// tsc-hash: 2feb57fb3012195ec298b8373aae179205e425727845272eac7ef6231ed69cc7
    /// tsc-span: _tsc.js:65347-65410
    ///
    /// The verdict/report worker behind has_excess_properties — one
    /// walk for both faces (tsc's reportErrors2 parameter), so the
    /// head-site reporter (check.rs report_excess_property_head)
    /// cannot drift from the relation's verdict. With `report_node`
    /// the unknown-property arm emits tsc's parent-skipped 2353/2561
    /// at the excess property's name. The discriminant-incompatibility
    /// arm threads reportErrors into the property relation, then
    /// stacks 2326; isRelatedTo adds the kept outer relation head.
    pub(crate) fn excess_properties_worker(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
        report_node: Option<tsc_syntax::NodeId>,
    ) -> CheckResult<ExcessPropertyOutcome> {
        if !self.st.is_excess_property_check_target(target)
            || !self
                .st
                .options
                .strict_option_value(self.st.options.no_implicit_any)
                && self
                    .st
                    .tables
                    .object_flags_of(target)
                    .intersects(ObjectFlags::JS_LITERAL)
        {
            return Ok(ExcessPropertyOutcome::None);
        }
        let is_comparing_jsx_attributes = self
            .st
            .tables
            .object_flags_of(source)
            .intersects(ObjectFlags::JSX_ATTRIBUTES);
        if self.relation == RelationKind::Assignable || self.relation == RelationKind::Comparable {
            // tsc tests the global `Object` type here, not the intrinsic
            // empty-object sentinel.  In particular, a union containing
            // `Object` accepts otherwise-unknown object-literal properties.
            let global_object = self.st.global_object_type()?;
            if self.st.is_type_subset_of(global_object, target)?
                || (!is_comparing_jsx_attributes && self.st.is_empty_object_type(target)?)
            {
                return Ok(ExcessPropertyOutcome::None);
            }
        }
        let mut reduced_target = target;
        let mut check_types: Option<TypeListCopy> = None;
        if self.flags(target).intersects(TypeFlags::UNION) {
            reduced_target = match self.find_matching_discriminant_type(source, target)? {
                Some(discriminant) => discriminant,
                None => self.st.filter_primitives_if_contains_non_primitive(target),
            };
            check_types = Some(if self.flags(reduced_target).intersects(TypeFlags::UNION) {
                TypeListCopy::new(self.union_members(reduced_target))
            } else {
                TypeListCopy::new(&[reduced_target])
            });
        }
        let source_symbol = self.st.tables.type_of(source).symbol;
        for prop in self.st.get_properties_of_type(source)? {
            if self.should_check_as_excess_property(prop, source_symbol) {
                let name = self.st.binder.symbol(prop).escaped_name;
                if is_comparing_jsx_attributes && name.as_js().contains("-") {
                    continue;
                }
                if !self.st.is_known_property(reduced_target, name)? {
                    let diagnostic = if let Some(error_node) = report_node {
                        Some(self.create_excess_property_diagnostic(
                            source,
                            prop,
                            reduced_target,
                            error_node,
                        )?)
                    } else if report_errors {
                        if let Some(error_node) = self.error_state.error_node {
                            self.report_excess_property_into_relation(
                                source,
                                prop,
                                reduced_target,
                                error_node,
                            )?;
                        }
                        None
                    } else {
                        None
                    };
                    return Ok(ExcessPropertyOutcome::UnknownProperty {
                        diagnostic: diagnostic.map(Box::new),
                    });
                }
                if let Some(check_types) = &check_types {
                    let prop_type = self.st.get_type_of_symbol(prop)?;
                    let target_prop_type = self.get_type_of_property_in_types(check_types, name)?;
                    // 65401-65405: this relation is diagnostic-active
                    // in the reporting walk; suppressing it loses the
                    // innermost failure level before 2326 is stacked.
                    if !is_true(self.is_related_to(
                        prop_type,
                        target_prop_type,
                        RecursionFlags::BOTH,
                        report_errors,
                        IntersectionState::NONE,
                    )?) {
                        if report_errors {
                            let name = self.st.symbol_name_as_written(prop);
                            self.report_error_js(
                                &diagnostics::Types_of_property_0_are_incompatible,
                                vec![name],
                            )?;
                        }
                        return Ok(ExcessPropertyOutcome::Incompatible);
                    }
                }
            }
        }
        Ok(ExcessPropertyOutcome::None)
    }

    /// tsc-port: hasExcessProperties @6.0.3 (the reporting arm)
    /// tsc-hash: 85019325552f64210f52438de819d2a61ffab4726c818f66c88ab374044f2d35
    /// tsc-span: _tsc.js:65366-65398
    ///
    /// The JSX half (isJsxAttributes errorNode / JSX-attribute name
    /// suggestion, 65369-65380) reports at the bound JSX attribute
    /// name and uses the ordinary property-spelling suggestion. The
    /// non-JSX half:
    /// the row anchors at the excess property's own name when its
    /// declaration sits inside the source literal in the same file
    /// (65382-65389), an Identifier name probes the spelling
    /// suggestion, and the parent-skipped report means the 2353/2561
    /// IS the top-level code — the relation head never lands.
    fn create_excess_property_diagnostic(
        &mut self,
        source: TypeId,
        prop: tsc_binder::SymbolId,
        reduced_target: TypeId,
        error_node: tsc_syntax::NodeId,
    ) -> CheckResult<Diagnostic> {
        let report =
            self.resolve_excess_property_report(source, prop, reduced_target, error_node)?;
        match report.kind {
            ExcessPropertyReportKind::Jsx {
                source_text,
                target_text,
                prop_text,
                suggestion,
            } => {
                // JSX excess-property rows do not use the object-literal
                // parent-skipped protocol. tsc first reports the 2339/2551
                // detail into errorInfo, then reportRelationError prepends
                // the generic 2322. This head-site adapter owns the final
                // source location, so materialize the same complete chain.
                let detail = match suggestion {
                    Some(suggestion) => MessageChain::new_js(
                        &tsc_diagnostics::gen::Property_0_does_not_exist_on_type_1_Did_you_mean_2,
                        &[prop_text, target_text.clone(), suggestion],
                    ),
                    None => MessageChain::new_js(
                        &tsc_diagnostics::gen::Property_0_does_not_exist_on_type_1,
                        &[prop_text, target_text.clone()],
                    ),
                };
                let message = MessageChain::new_js(
                    &tsc_diagnostics::gen::Type_0_is_not_assignable_to_type_1,
                    &[source_text, target_text],
                )
                .with_next(vec![detail]);
                let mut diagnostic = self.st.create_error(
                    Some(report.node),
                    &tsc_diagnostics::gen::Type_0_is_not_assignable_to_type_1,
                    &[],
                );
                diagnostic.message = message;
                Ok(diagnostic)
            }
            ExcessPropertyReportKind::ObjectLiteral {
                target_text,
                prop_text,
                suggestion,
            } => {
                let diagnostic = match suggestion {
                    Some(suggestion) => self.st.create_error_js(
                        Some(report.node),
                        &tsc_diagnostics::gen::Object_literal_may_only_specify_known_properties_but_0_does_not_exist_in_type_1_Did_you_mean_to_write_2,
                        &[prop_text.as_js(), (&target_text).into(), suggestion.as_js()],
                    ),
                    None => self.st.create_error_js(
                        Some(report.node),
                        &tsc_diagnostics::gen::Object_literal_may_only_specify_known_properties_and_0_does_not_exist_in_type_1,
                        &[prop_text.as_js(), (&target_text).into()],
                    ),
                };
                Ok(diagnostic)
            }
        }
    }

    fn report_excess_property_into_relation(
        &mut self,
        source: TypeId,
        prop: tsc_binder::SymbolId,
        reduced_target: TypeId,
        error_node: tsc_syntax::NodeId,
    ) -> CheckResult<()> {
        let report =
            self.resolve_excess_property_report(source, prop, reduced_target, error_node)?;
        self.error_state.error_node = Some(report.node);
        match report.kind {
            ExcessPropertyReportKind::Jsx {
                target_text,
                prop_text,
                suggestion,
                ..
            } => match suggestion {
                Some(suggestion) => self.report_error_js(
                    &tsc_diagnostics::gen::Property_0_does_not_exist_on_type_1_Did_you_mean_2,
                    vec![prop_text, target_text, suggestion],
                )?,
                None => self.report_error_js(
                    &tsc_diagnostics::gen::Property_0_does_not_exist_on_type_1,
                    vec![prop_text, target_text],
                )?,
            },
            ExcessPropertyReportKind::ObjectLiteral {
                target_text,
                prop_text,
                suggestion,
            } => {
                match suggestion {
                    Some(suggestion) => self.report_error_js(
                        &tsc_diagnostics::gen::Object_literal_may_only_specify_known_properties_but_0_does_not_exist_in_type_1_Did_you_mean_to_write_2,
                        vec![prop_text, target_text, suggestion],
                    )?,
                    None => self.report_error_js(
                        &tsc_diagnostics::gen::Object_literal_may_only_specify_known_properties_and_0_does_not_exist_in_type_1,
                        vec![prop_text, target_text],
                    )?,
                }
                // tsgo suppresses the relation head and a property
                // incompatibility above this row by inspecting the chain
                // (reportRelationError, reportError).
            }
        }
        Ok(())
    }

    fn resolve_excess_property_report(
        &mut self,
        source: TypeId,
        prop: tsc_binder::SymbolId,
        reduced_target: TypeId,
        error_node: tsc_syntax::NodeId,
    ) -> CheckResult<ExcessPropertyReport> {
        let error_target = self.st.filter_type_with(reduced_target, |state, member| {
            Ok(state.is_excess_property_check_target(member))
        })?;
        let is_jsx = |state: &CheckerState, node: tsc_syntax::NodeId| {
            matches!(
                state.kind_of(node),
                tsc_syntax::SyntaxKind::JsxAttributes
                    | tsc_syntax::SyntaxKind::JsxOpeningElement
                    | tsc_syntax::SyntaxKind::JsxSelfClosingElement
            )
        };
        let comparing_jsx = is_jsx(self.st, error_node)
            || self
                .st
                .parent_of(error_node)
                .is_some_and(|parent| is_jsx(self.st, parent));
        let prop_symbol = self.st.binder.symbol(prop);
        let prop_declaration = prop_symbol.value_declaration;
        let prop_text = self.st.symbol_name_as_written(prop);
        if comparing_jsx {
            let mut report_node = error_node;
            if let Some(prop_declaration) = prop_declaration {
                if matches!(
                    self.st.data_of(prop_declaration),
                    tsc_syntax::NodeData::JsxAttribute(_)
                ) {
                    if let Some(name) = tsc_binder::node_util::get_name_of_declaration(
                        &tsc_syntax::Published,
                        prop_declaration,
                    ) {
                        report_node = name;
                    }
                }
            }
            // JSX excess-property rows do not use the object-literal
            // parent-skipped protocol. tsc first reports the 2339/2551
            // detail into errorInfo, then reportRelationError prepends
            // the generic 2322. This head-site adapter owns the final
            // source location, so materialize the same complete chain
            // before returning UnknownProperty to its caller.
            let source_text = self.st.type_to_string(source)?;
            let target_text = self.st.type_to_string(error_target)?;
            let target_properties = self.st.get_properties_of_type(error_target)?;
            let jsx_specific = match prop_text.as_str() {
                Some("for") => target_properties
                    .iter()
                    .copied()
                    .find(|&candidate| self.st.symbol_display_name(candidate) == "htmlFor"),
                Some("class") => target_properties
                    .iter()
                    .copied()
                    .find(|&candidate| self.st.symbol_display_name(candidate) == "className"),
                _ => None,
            };
            let suggestion_symbol = jsx_specific.or_else(|| {
                self.st.get_spelling_suggestion_for_name(
                    &prop_text,
                    &target_properties,
                    SymbolFlags::VALUE,
                )
            });
            // The JSX branch renders symbolToString(suggestionSymbol), the
            // written face (_tsc.js:65373-65374); only the object-literal
            // branch below and the property/element accesses use symbolName.
            let suggestion = suggestion_symbol
                .map(|suggestion_symbol| self.st.symbol_name_as_written(suggestion_symbol));
            return Ok(ExcessPropertyReport {
                node: report_node,
                kind: ExcessPropertyReportKind::Jsx {
                    source_text,
                    target_text,
                    prop_text,
                    suggestion,
                },
            });
        }
        let object_literal_declaration = self.st.tables.type_of(source).symbol.and_then(|symbol| {
            self.st
                .binder
                .symbol(symbol)
                .declarations()
                .first()
                .copied()
        });
        let mut report_node = error_node;
        let mut suggestion = None;
        if let (Some(prop_declaration), Some(object_literal_declaration)) =
            (prop_declaration, object_literal_declaration)
        {
            let mut inside = false;
            let mut cursor = Some(prop_declaration);
            while let Some(node) = cursor {
                if node == object_literal_declaration {
                    inside = true;
                    break;
                }
                cursor = self.st.parent_of(node);
            }
            let same_file = std::ptr::eq(
                self.st.binder.source_of_node(object_literal_declaration) as *const _,
                self.st.binder.source_of_node(error_node) as *const _,
            );
            if inside && same_file {
                let name = tsc_binder::node_util::get_name_of_declaration(
                    &tsc_syntax::Published,
                    prop_declaration,
                );
                if let Some(name) = name {
                    report_node = name;
                    if matches!(self.st.data_of(name), tsc_syntax::NodeData::Identifier(_)) {
                        suggestion = self.st.get_suggestion_for_nonexistent_property(
                            Some(name),
                            &prop_text,
                            error_target,
                        )?;
                    }
                }
            }
        }
        let target_text = self.st.type_to_string(error_target)?;
        Ok(ExcessPropertyReport {
            node: report_node,
            kind: ExcessPropertyReportKind::ObjectLiteral {
                target_text,
                prop_text,
                suggestion,
            },
        })
    }

    fn should_check_as_excess_property(
        &self,
        prop: tsc_binder::SymbolId,
        container: Option<tsc_binder::SymbolId>,
    ) -> bool {
        let Some(container) = container else {
            return false;
        };
        let prop_declaration = self.st.binder.symbol(prop).value_declaration;
        let container_declaration = self.st.binder.symbol(container).value_declaration;
        match (prop_declaration, container_declaration) {
            (Some(prop_declaration), Some(container_declaration)) => {
                self.st
                    .binder
                    .source_of_node(prop_declaration)
                    .arena
                    .node(prop_declaration)
                    .parent
                    == Some(container_declaration)
            }
            // The `children` property synthesized from a JSX element's body:
            // its fabricated declaration is a child of the attributes node.
            (None, Some(container_declaration)) => {
                *self
                    .st
                    .links
                    .symbol_cold()
                    .fabricated_declaration_parent
                    .get(prop)
                    == Some(container_declaration)
            }
            _ => false,
        }
    }

    /// tsc-port: getTypeOfPropertyInTypes @6.0.3
    /// tsc-hash: c9ac69cbc7b688113c52b401fd2f3f9bfc51f883792a0ce5250f12e1fd6bd128
    /// tsc-span: _tsc.js:65332-65346
    ///
    /// Union constituents can themselves be unions or intersections
    /// (the review pin `({a}&{b})|{c}` caught the object-only slice
    /// fabricating undefinedType), so the property lookup branches on
    /// UnionOrIntersection exactly as 65336 does.
    pub(crate) fn get_type_of_property_in_types(
        &mut self,
        types: &[TypeId],
        name: impl NameKey,
    ) -> CheckResult<TypeId> {
        let name = name.name();
        let mut prop_types = Vec::with_capacity(types.len());
        for &ty in types {
            let apparent = self.st.get_apparent_type(ty)?;
            let prop = if self
                .st
                .tables
                .flags_of(apparent)
                .intersects(TypeFlags::UNION_OR_INTERSECTION)
            {
                self.st
                    .get_property_of_union_or_intersection_type(apparent, name, false)?
            } else {
                self.st.get_property_of_object_type(apparent, name)?
            };
            let prop_type = match prop {
                Some(prop) => self.st.get_type_of_symbol(prop)?,
                None => match self.st.get_applicable_index_info_for_name(apparent, name)? {
                    Some(index_type) => index_type,
                    None => self.st.tables.intrinsics.undefined,
                },
            };
            prop_types.push(prop_type);
        }
        self.st
            .get_union_type_ex(&prop_types, UnionReduction::Literal)
    }

    /// tsc-port: findMatchingDiscriminantType @6.0.3
    /// tsc-hash: e07652728870af7f3805be6bccca52c6ee84e585ffe0f0357a2c25c15d97a973
    /// tsc-span: _tsc.js:90518-90536
    ///
    /// Both arms are live (the review pin `{kind:"a",x:1,y:2}` →
    /// discriminated union caught the missing
    /// discriminateTypeByDiscriminableItems arm returning a wrong
    /// Related); `isRelatedTo` is the closure argument, so the port
    /// lives on RelationChecker.
    pub(crate) fn find_matching_discriminant_type(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        if self.flags(target).intersects(TypeFlags::UNION)
            && self.flags(source).intersects(TypeFlags::from_bits(
                TypeFlags::INTERSECTION.bits() | TypeFlags::OBJECT.bits(),
            ))
        {
            if let Some(matched) = self
                .st
                .get_matching_union_constituent_for_type(target, source)?
            {
                return Ok(Some(matched));
            }
            let source_properties = self.st.get_properties_of_type(source)?;
            if let Some(filtered) = self
                .st
                .find_discriminant_properties(&source_properties, target)?
            {
                let discriminated =
                    self.discriminate_type_by_discriminable_items(target, &filtered)?;
                if discriminated != target {
                    return Ok(Some(discriminated));
                }
            }
        }
        Ok(None)
    }

    /// tsc-port: unionOrIntersectionRelatedTo @6.0.3
    /// tsc-hash: 2b6ff8e453c7e405f85843c53237bbaa689bc3452e0b9d7da8c90f9e57331414
    /// tsc-span: _tsc.js:65414-65465
    ///
    /// The comparable instantiable-constraint replacement (65440-65460)
    /// keys on Instantiable members — unconstructible before M4, so
    /// sameMap is the identity and the branch falls through as in tsc.
    pub(crate) fn union_or_intersection_related_to(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        if self.flags(source).intersects(TypeFlags::UNION) {
            if self.flags(target).intersects(TypeFlags::UNION) {
                if let TypeData::Union {
                    origin: Some(origin),
                    ..
                } = self.st.tables.type_of(source).data
                {
                    if self.st.tables.alias_symbol(target).is_some()
                        && matches!(&self.st.tables.type_of(origin).data,
                            TypeData::Intersection { types } if self.st.tables.list(*types).contains(&target))
                    {
                        return Ok(Ternary::TRUE);
                    }
                }
                if let TypeData::Union {
                    origin: Some(origin),
                    ..
                } = self.st.tables.type_of(target).data
                {
                    if self.st.tables.alias_symbol(source).is_some()
                        && matches!(&self.st.tables.type_of(origin).data,
                            TypeData::Union { types, .. } if self.st.tables.list(*types).contains(&source))
                    {
                        return Ok(Ternary::TRUE);
                    }
                }
            }
            return if self.relation == RelationKind::Comparable {
                self.some_type_related_to_type(
                    source,
                    target,
                    report_errors && !self.flags(source).intersects(TypeFlags::PRIMITIVE),
                    intersection_state,
                )
            } else {
                self.each_type_related_to_type(
                    source,
                    target,
                    report_errors && !self.flags(source).intersects(TypeFlags::PRIMITIVE),
                    intersection_state,
                )
            };
        }
        if self.flags(target).intersects(TypeFlags::UNION) {
            let regular_source = self.st.get_regular_type_of_object_literal(source)?;
            return self.type_related_to_some_type(
                regular_source,
                target,
                report_errors
                    && !self.flags(source).intersects(TypeFlags::PRIMITIVE)
                    && !self.flags(target).intersects(TypeFlags::PRIMITIVE),
                intersection_state,
            );
        }
        if self.flags(target).intersects(TypeFlags::INTERSECTION) {
            return self.type_related_to_each_type(
                source,
                target,
                report_errors,
                IntersectionState::TARGET,
            );
        }
        // 65433-65456: for comparability against a primitive, an
        // intersection source steps its instantiable constituents to
        // their base constraints first; a non-intersection result
        // compares in both directions.
        let mut source = source;
        if self.relation == RelationKind::Comparable
            && self.flags(target).intersects(TypeFlags::PRIMITIVE)
        {
            let count = self.union_member_count(source);
            let mut constraints = Vec::with_capacity(count);
            let mut changed = false;
            for i in 0..count {
                let member = self.union_members(source)[i];
                let constraint = if self.flags(member).intersects(TypeFlags::INSTANTIABLE) {
                    let base = self.st.get_base_constraint_of_type(member)?;
                    base.unwrap_or(self.st.tables.intrinsics.unknown)
                } else {
                    member
                };
                if constraint != member {
                    changed = true;
                }
                constraints.push(constraint);
            }
            if changed {
                source = self
                    .st
                    .get_intersection_type(&constraints, tsc_types::IntersectionFlags::NONE)?;
                if self.flags(source).intersects(TypeFlags::NEVER) {
                    return Ok(Ternary::FALSE);
                }
                if !self.flags(source).intersects(TypeFlags::INTERSECTION) {
                    let result = self.is_related_to(
                        source,
                        target,
                        RecursionFlags::SOURCE,
                        /*report_errors*/ false,
                        IntersectionState::NONE,
                    )?;
                    if !is_false(result) {
                        return Ok(result);
                    }
                    return self.is_related_to(
                        target,
                        source,
                        RecursionFlags::SOURCE,
                        /*report_errors*/ false,
                        IntersectionState::NONE,
                    );
                }
            }
        }
        self.some_type_related_to_type(
            source,
            target,
            /*report_errors*/ false,
            IntersectionState::SOURCE,
        )
    }

    /// Consumed by the 4.6 structural arms (structuredTypeRelatedTo's
    /// source-union dispatch); ported with its family per the steps
    /// doc.
    /// tsc-port: eachTypeRelatedToSomeType @6.0.3
    /// tsc-hash: b9bb261a94173a03379c5bc2d6e22817708d020d37d3922ecd5556d86b7eda94
    /// tsc-span: _tsc.js:65466-65483
    pub(crate) fn each_type_related_to_some_type(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Ternary> {
        let mut result = Ternary::TRUE;
        for i in 0..self.union_member_count(source) {
            let source_type = self.union_members(source)[i];
            let related = self.type_related_to_some_type(
                source_type,
                target,
                /*report_errors*/ false,
                IntersectionState::NONE,
            )?;
            if !is_true(related) {
                return Ok(Ternary::FALSE);
            }
            result = ternary_and(result, related);
        }
        Ok(result)
    }

    /// tsc-port: typeRelatedToSomeType @6.0.3
    /// tsc-hash: 60b1f206bc16f1514cf3b15ef5285f32cb1049c794249abdad2cc0be24424b46
    /// tsc-span: _tsc.js:65484-65543
    ///
    /// getBestMatchingType (error elaboration) is dead without error
    /// reporting.
    fn type_related_to_some_type(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        if self.flags(target).intersects(TypeFlags::UNION) {
            if self.contains_type_ordered(self.union_members(target), source) {
                return Ok(Ternary::TRUE);
            }
            let source_flags = self.flags(source).bits();
            if self.relation != RelationKind::Comparable
                && self
                    .st
                    .tables
                    .object_flags_of(target)
                    .intersects(ObjectFlags::PRIMITIVE_UNION)
                && source_flags & TypeFlags::ENUM_LITERAL.bits() == 0
                && (source_flags
                    & (TypeFlags::STRING_LITERAL.bits()
                        | TypeFlags::BOOLEAN_LITERAL.bits()
                        | TypeFlags::BIG_INT_LITERAL.bits())
                    != 0
                    || ((self.relation == RelationKind::Subtype
                        || self.relation == RelationKind::StrictSubtype)
                        && source_flags & TypeFlags::NUMBER_LITERAL.bits() != 0))
            {
                let source_type = self.st.tables.type_of(source);
                let alternate_form = if Some(source) == source_type.regular_type() {
                    source_type.fresh_type()
                } else {
                    source_type.regular_type()
                };
                let primitive = if source_flags & TypeFlags::STRING_LITERAL.bits() != 0 {
                    Some(self.st.tables.intrinsics.string)
                } else if source_flags & TypeFlags::NUMBER_LITERAL.bits() != 0 {
                    Some(self.st.tables.intrinsics.number)
                } else if source_flags & TypeFlags::BIG_INT_LITERAL.bits() != 0 {
                    Some(self.st.tables.intrinsics.bigint)
                } else {
                    None
                };
                let matched = primitive
                    .is_some_and(|p| self.contains_type_ordered(self.union_members(target), p))
                    || alternate_form
                        .is_some_and(|a| self.contains_type_ordered(self.union_members(target), a));
                return Ok(if matched {
                    Ternary::TRUE
                } else {
                    Ternary::FALSE
                });
            }
            if let Some(matched) = self
                .st
                .get_matching_union_constituent_for_type(target, source)?
            {
                let related = self.is_related_to(
                    source,
                    matched,
                    RecursionFlags::TARGET,
                    /*report_errors*/ false,
                    intersection_state,
                )?;
                if is_true(related) {
                    return Ok(related);
                }
            }
        }
        for i in 0..self.union_member_count(target) {
            let ty = self.union_members(target)[i];
            let related = self.is_related_to(
                source,
                ty,
                RecursionFlags::TARGET,
                /*report_errors*/ false,
                intersection_state,
            )?;
            if is_true(related) {
                return Ok(related);
            }
        }
        if report_errors {
            let best_matching_type = self.st.get_best_matching_type(source, target)?;
            // W2c: the best-match choice is part of this walk's elaboration.
            self.error_state.order_sensitive |= self.st.order_guard.take_structural();
            if let Some(best_matching_type) = best_matching_type {
                self.is_related_to(
                    source,
                    best_matching_type,
                    RecursionFlags::TARGET,
                    /*report_errors*/ true,
                    intersection_state,
                )?;
            }
        }
        Ok(Ternary::FALSE)
    }

    /// tsc-port: typeRelatedToEachType @6.0.3
    /// tsc-hash: 765c5043d4861a0824a4234be5ef00f60eb9fbe48e444270eda51957e9dad8c2
    /// tsc-span: _tsc.js:65544-65563
    fn type_related_to_each_type(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        let mut result = Ternary::TRUE;
        for i in 0..self.union_member_count(target) {
            let target_type = self.union_members(target)[i];
            let related = self.is_related_to(
                source,
                target_type,
                RecursionFlags::TARGET,
                report_errors,
                intersection_state,
            )?;
            if !is_true(related) {
                if report_errors
                    && self
                        .st
                        .order_guard
                        .two_post_init(self.union_members(target).iter().copied())
                {
                    // W2c (F40): the first failing member is the one reported
                    // (display-class, owned by this walk's error state).
                    self.error_state.order_sensitive |=
                        crate::order_guard::OrderReason::FIRST_FAILURE.bits();
                }
                return Ok(Ternary::FALSE);
            }
            result = ternary_and(result, related);
        }
        Ok(result)
    }

    /// tsc-port: someTypeRelatedToType @6.0.3
    /// tsc-hash: 1d847d64530df31f378de687a582848df74fb7d0643c74f51646142a6a0b52da
    /// tsc-span: _tsc.js:65564-65585
    fn some_type_related_to_type(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        if self.flags(source).intersects(TypeFlags::UNION)
            && self.contains_type_ordered(self.union_members(source), target)
        {
            return Ok(Ternary::TRUE);
        }
        let len = self.union_member_count(source);
        for index in 0..len {
            let source_type = self.union_members(source)[index];
            let related = self.is_related_to(
                source_type,
                target,
                RecursionFlags::SOURCE,
                report_errors && index + 1 == len,
                intersection_state,
            )?;
            if is_true(related) {
                return Ok(related);
            }
        }
        if report_errors
            && self
                .st
                .order_guard
                .two_post_init(self.union_members(source).iter().copied())
        {
            // W2c (F40): only the LAST member reports, so the reported
            // member depends on the stored order (display-class).
            self.error_state.order_sensitive |=
                crate::order_guard::OrderReason::FIRST_FAILURE.bits();
        }
        Ok(Ternary::FALSE)
    }

    /// tsc-port: getUndefinedStrippedTargetIfNeeded @6.0.3
    /// tsc-hash: 45e8325a55be5a972853ecc64b0da3218d6a633e6d2087f63b706a5499a2d645
    /// tsc-span: _tsc.js:65586-65591
    fn get_undefined_stripped_target_if_needed(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> TypeId {
        if self.flags(source).intersects(TypeFlags::UNION)
            && self.flags(target).intersects(TypeFlags::UNION)
        {
            let source_types = self.union_members(source);
            let target_types = self.union_members(target);
            if !self.flags(source_types[0]).intersects(TypeFlags::UNDEFINED)
                && self.flags(target_types[0]).intersects(TypeFlags::UNDEFINED)
            {
                return self.st.tables.filter_type(target, |tables, t| {
                    !tables.flags_of(t).intersects(TypeFlags::UNDEFINED)
                });
            }
        }
        target
    }

    /// tsc-port: eachTypeRelatedToType @6.0.3
    /// tsc-hash: 47835eb4cc21aa44bca8d8ab92f0ffc03902a74c0a8dfc924d255f361f45de2a
    /// tsc-span: _tsc.js:65592-65629
    fn each_type_related_to_type(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        let mut result = Ternary::TRUE;
        let undefined_stripped_target =
            self.get_undefined_stripped_target_if_needed(source, target);
        for i in 0..self.union_member_count(source) {
            let source_type = self.union_members(source)[i];
            if self
                .flags(undefined_stripped_target)
                .intersects(TypeFlags::UNION)
            {
                let stripped_types = self.union_members(undefined_stripped_target);
                if self.union_member_count(source) >= stripped_types.len()
                    && self
                        .union_member_count(source)
                        .is_multiple_of(stripped_types.len())
                {
                    let related = self.is_related_to(
                        source_type,
                        stripped_types[i % stripped_types.len()],
                        RecursionFlags::BOTH,
                        /*report_errors*/ false,
                        intersection_state,
                    )?;
                    if is_true(related) {
                        result = ternary_and(result, related);
                        continue;
                    }
                }
            }
            let related = self.is_related_to(
                source_type,
                target,
                RecursionFlags::SOURCE,
                report_errors,
                intersection_state,
            )?;
            if !is_true(related) {
                if report_errors
                    && self
                        .st
                        .order_guard
                        .two_post_init(self.union_members(source).iter().copied())
                {
                    // W2c (F40): the elaboration names the FIRST failing
                    // member, whatever the outer union prints as
                    // (display-class, owned by this walk's error state).
                    self.error_state.order_sensitive |=
                        crate::order_guard::OrderReason::FIRST_FAILURE.bits();
                }
                return Ok(Ternary::FALSE);
            }
            result = ternary_and(result, related);
        }
        Ok(result)
    }

    /// tsc-port: recursiveTypeRelatedTo @6.0.3
    /// tsc-hash: c01e16ed6704c2e6750b4db767394bc24c68f6fdc6a15238ce6cb1ca77a1de10
    /// tsc-span: _tsc.js:65725-65871
    ///
    /// THE maybe stack, with checker-key §1.2's four invariants. The
    /// cache-hit variance-replay branch (65744-65750, instantiateType
    /// against reportUnmeasurable/reportUnreliable mappers) is only
    /// reachable during variance measurement — dead until M4 5.3b, as
    /// is the propagatingVarianceFlags accumulation (outofband handler
    /// is never installed in M3). A CheckAbort unwinds the stacks
    /// exactly like a False WITHOUT caching anything.
    /// tsc-port: typeArgumentsRelatedTo @6.0.3
    /// tsc-hash: 48c9af2e688dd0f7f130ca540d0bd3d9202216800c1de96f5c3f5cacdf2be4e3
    /// tsc-span: _tsc.js:65630-65724
    pub(crate) fn type_arguments_related_to<L: RelationArguments>(
        &mut self,
        sources: L,
        targets: L,
        variances: &[tsc_types::VarianceFlags],
        report_errors: bool,
        intersection_state: IntersectionState,
    ) -> CheckResult<Ternary> {
        use tsc_types::VarianceFlags;
        let source_len = sources.types(&self.st.tables).len();
        let target_len = targets.types(&self.st.tables).len();
        if source_len != target_len && self.relation == RelationKind::Identity {
            return Ok(Ternary::FALSE);
        }
        let length = source_len.min(target_len);
        let mut result = Ternary::TRUE;
        for i in 0..length {
            let variance_flags = if i < variances.len() {
                variances[i]
            } else {
                VarianceFlags::COVARIANT
            };
            let variance = variance_flags.bits() & VarianceFlags::VARIANCE_MASK.bits();
            if variance == VarianceFlags::INDEPENDENT.bits() {
                continue;
            }
            let s = sources.types(&self.st.tables)[i];
            let t = targets.types(&self.st.tables)[i];
            let related;
            if variance_flags.intersects(VarianceFlags::UNMEASURABLE) {
                // Unmeasurable arguments compare identically (or as
                // mutually related under the identity relation).
                related = if self.relation == RelationKind::Identity {
                    self.is_related_to(
                        s,
                        t,
                        RecursionFlags::BOTH,
                        /*report_errors*/ false,
                        IntersectionState::NONE,
                    )?
                } else {
                    self.st.compare_types_identical(s, t)?
                };
            } else {
                if !self.st.variance_stack.is_empty()
                    && variance_flags.intersects(VarianceFlags::UNRELIABLE)
                {
                    let mapper = self.st.report_unreliable_mapper;
                    self.st.instantiate_type(s, Some(mapper))?;
                }
                if variance == VarianceFlags::COVARIANT.bits() {
                    related = self.is_related_to(
                        s,
                        t,
                        RecursionFlags::BOTH,
                        report_errors,
                        intersection_state,
                    )?;
                } else if variance == VarianceFlags::CONTRAVARIANT.bits() {
                    related = self.is_related_to(
                        t,
                        s,
                        RecursionFlags::BOTH,
                        report_errors,
                        intersection_state,
                    )?;
                } else if variance == VarianceFlags::BIVARIANT.bits() {
                    let backwards = self.is_related_to(
                        t,
                        s,
                        RecursionFlags::BOTH,
                        /*report_errors*/ false,
                        IntersectionState::NONE,
                    )?;
                    related = if !is_false(backwards) {
                        backwards
                    } else {
                        self.is_related_to(
                            s,
                            t,
                            RecursionFlags::BOTH,
                            report_errors,
                            intersection_state,
                        )?
                    };
                } else {
                    // Invariant: related in both directions.
                    let forward = self.is_related_to(
                        s,
                        t,
                        RecursionFlags::BOTH,
                        report_errors,
                        intersection_state,
                    )?;
                    related = if !is_false(forward) {
                        ternary_and(
                            forward,
                            self.is_related_to(
                                t,
                                s,
                                RecursionFlags::BOTH,
                                report_errors,
                                intersection_state,
                            )?,
                        )
                    } else {
                        forward
                    };
                }
            }
            if is_false(related) {
                return Ok(Ternary::FALSE);
            }
            result = ternary_and(result, related);
        }
        Ok(result)
    }

    /// tsc-port: recursiveTypeRelatedTo @6.0.3
    /// tsc-hash: c01e16ed6704c2e6750b4db767394bc24c68f6fdc6a15238ce6cb1ca77a1de10
    /// tsc-span: _tsc.js:65725-65871
    pub(crate) fn recursive_type_related_to(
        &mut self,
        source: TypeId,
        target: TypeId,
        report_errors: bool,
        intersection_state: IntersectionState,
        recursion_flags: RecursionFlags,
    ) -> CheckResult<Ternary> {
        if self.work.overflow {
            return Ok(Ternary::FALSE);
        }
        let id = self.st.canonical_relation_key(
            source,
            target,
            intersection_state,
            self.relation,
            /*ignore_constraints*/ false,
        )?;
        perf::bump(PerfCounter::RelationLookups);
        if let Some(entry) = self
            .st
            .relations
            .cache_mut(self.relation)
            .probe_canonical(&id)
        {
            perf::bump(PerfCounter::RelationEntryFound);
            // 65739-65741: a failed, non-overflow cached relation is
            // deliberately recomputed in reporting mode so the exact
            // nested error path can be reconstructed.
            let replay_failure = report_errors
                && entry.intersects(RelationComparisonResult::FAILED)
                && !entry.intersects(RelationComparisonResult::OVERFLOW);
            if replay_failure {
                perf::bump(PerfCounter::RelationRecomputedForDiagnostic);
            } else {
                perf::bump(PerfCounter::RelationReturnedCached);
                // tsgo (relater.go:3106): the entry's Reports* bits join
                // the reliability flags of the comparison in progress.
                self.st.reliability_flags = RelationComparisonResult::from_bits(
                    self.st.reliability_flags.bits()
                        | (entry.bits() & RelationComparisonResult::REPORTS_MASK.bits()),
                );
                if report_errors && entry.intersects(RelationComparisonResult::OVERFLOW) {
                    let source_text = self.st.type_to_string(source)?;
                    let target_text = self.st.type_to_string(target)?;
                    self.report_error_js(
                        &diagnostics::Excessive_complexity_comparing_types_0_and_1,
                        vec![source_text, target_text],
                    )?;
                }
                return Ok(if entry.intersects(RelationComparisonResult::SUCCEEDED) {
                    Ternary::TRUE
                } else {
                    Ternary::FALSE
                });
            }
        }
        if self.work.relation_count <= 0 {
            self.work.overflow = true;
            return Ok(Ternary::FALSE);
        }
        if !self.work.maybe_keys.is_empty() {
            if self.has_active_key(&id) {
                return Ok(Ternary::MAYBE);
            }
            if id.has_constraint_marker() {
                let broadest = self.st.canonical_relation_key(
                    source,
                    target,
                    intersection_state,
                    self.relation,
                    /*ignore_constraints*/ true,
                )?;
                if self.has_active_key(&broadest) {
                    return Ok(Ternary::MAYBE);
                }
            }
            if self.work.source_depth == 100 || self.work.target_depth == 100 {
                // tsgo (relater.go:3135-3140) stops relating at 100 levels
                // and assumes the types related, as it does for a
                // comparison already in progress; tsc 6.0 failed the whole
                // comparison with TS2321.
                return Ok(Ternary::MAYBE);
            }
        }
        let maybe_start = self.work.maybe_count;
        self.push_active_key(&id);
        let save_expanding_flags = self.work.expanding_flags;
        let save_source_depth = self.work.source_depth;
        let save_target_depth = self.work.target_depth;
        let mut save_reliability_flags = None;
        let outcome = (|| {
            if recursion_flags.intersects(RecursionFlags::SOURCE) {
                if self.work.source_stack.len() == self.work.source_depth {
                    self.work.source_stack.push(RelationStackEntry::new(source));
                } else {
                    self.work.source_stack[self.work.source_depth] =
                        RelationStackEntry::new(source);
                }
                self.work.source_depth += 1;
                if !self.work.expanding_flags.intersects(ExpandingFlags::SOURCE)
                    && self.st.is_deeply_nested_on_stack(
                        source,
                        &self.work.source_stack,
                        self.work.source_depth,
                        3,
                    )?
                {
                    self.work.expanding_flags = ExpandingFlags::from_bits(
                        self.work.expanding_flags.bits() | ExpandingFlags::SOURCE.bits(),
                    );
                }
            }
            if recursion_flags.intersects(RecursionFlags::TARGET) {
                if self.work.target_stack.len() == self.work.target_depth {
                    self.work.target_stack.push(RelationStackEntry::new(target));
                } else {
                    self.work.target_stack[self.work.target_depth] =
                        RelationStackEntry::new(target);
                }
                self.work.target_depth += 1;
                if !self.work.expanding_flags.intersects(ExpandingFlags::TARGET)
                    && self.st.is_deeply_nested_on_stack(
                        target,
                        &self.work.target_stack,
                        self.work.target_depth,
                        3,
                    )?
                {
                    self.work.expanding_flags = ExpandingFlags::from_bits(
                        self.work.expanding_flags.bits() | ExpandingFlags::TARGET.bits(),
                    );
                }
            }
            // tsgo (relater.go:3155-3156): this comparison collects its
            // own reliability flags.
            save_reliability_flags = Some(self.st.reliability_flags);
            self.st.reliability_flags = RelationComparisonResult::NONE;
            if self.work.expanding_flags == ExpandingFlags::BOTH {
                let (depth, target_depth) = (self.work.source_depth, self.work.target_depth);
                self.st
                    .trace_instant("recursiveTypeRelatedTo_DepthLimit", || {
                        relation_trace_args(source, target)
                            .with("depth", depth)
                            .with("targetDepth", target_depth)
                    });
                Ok(Ternary::MAYBE)
            } else {
                let _sample = self.st.trace_sample(
                    tsc_types::tracing::Phase::CheckTypes,
                    "structuredTypeRelatedTo",
                    || relation_trace_args(source, target),
                );
                self.structured_type_related_to(source, target, report_errors, intersection_state)
            }
        })();
        // tsgo (relater.go:3169-3170): the flags this comparison saw go
        // into its cache entry and join the enclosing comparison's — on
        // the Err unwind too.
        let propagating_variance_flags = match save_reliability_flags {
            Some(saved) => {
                let flags = self.st.reliability_flags;
                self.st.reliability_flags =
                    RelationComparisonResult::from_bits(flags.bits() | saved.bits());
                flags
            }
            None => RelationComparisonResult::NONE,
        };
        self.work.source_depth = save_source_depth;
        self.work.target_depth = save_target_depth;
        self.work.expanding_flags = save_expanding_flags;
        let result = match outcome {
            Ok(result) => result,
            Err(err) => {
                // CheckAbort: unwind this frame's maybe entries
                // without caching any verdict.
                self.reset_maybe_stack(
                    maybe_start,
                    /*mark_all_as_succeeded*/ false,
                    propagating_variance_flags,
                );
                return Err(err);
            }
        };
        if is_true(result) || result == Ternary::MAYBE {
            if result == Ternary::TRUE
                || (self.work.source_depth == 0 && self.work.target_depth == 0)
            {
                if result == Ternary::TRUE || result == Ternary::MAYBE {
                    self.reset_maybe_stack(
                        maybe_start,
                        /*mark_all_as_succeeded*/ true,
                        propagating_variance_flags,
                    );
                } else {
                    self.reset_maybe_stack(
                        maybe_start,
                        /*mark_all_as_succeeded*/ false,
                        propagating_variance_flags,
                    );
                }
            }
        } else {
            perf::bump(PerfCounter::RelationSets);
            self.st.relations.cache_mut(self.relation).insert_canonical(
                id,
                RelationComparisonResult::from_bits(
                    RelationComparisonResult::FAILED.bits() | propagating_variance_flags.bits(),
                ),
            );
            self.work.relation_count -= 1;
            self.reset_maybe_stack(
                maybe_start,
                /*mark_all_as_succeeded*/ false,
                propagating_variance_flags,
            );
        }
        Ok(result)
    }

    fn has_active_key(&self, key: &CanonicalRelationKey) -> bool {
        if self.work.maybe_count > MAYBE_SCAN_LIMIT {
            return self.work.maybe_keys_set.contains(key);
        }
        let active = &self.work.maybe_keys[..self.work.maybe_count];
        // Canonical pairs have a single representation. Check the variant
        // of the search key once, outside the short scan.
        if let CanonicalRelationKey::Compact(wanted) = key {
            return active.iter().any(|candidate| {
                matches!(candidate, CanonicalRelationKey::Compact(bits) if bits == wanted)
            });
        }
        active.contains(key)
    }

    fn push_active_key(&mut self, key: &CanonicalRelationKey) {
        if self.work.maybe_count == self.work.maybe_keys.len() {
            self.work.maybe_keys.push(key.clone());
        } else {
            self.work.maybe_keys[self.work.maybe_count] = key.clone();
        }
        self.work.maybe_count += 1;
        if self.work.maybe_count == MAYBE_SCAN_LIMIT + 1 {
            self.work.maybe_keys_set.extend(
                self.work.maybe_keys[..self.work.maybe_count]
                    .iter()
                    .cloned(),
            );
        } else if self.work.maybe_count > MAYBE_SCAN_LIMIT {
            self.work.maybe_keys_set.insert(key.clone());
        }
    }

    fn reset_maybe_stack(
        &mut self,
        maybe_start: usize,
        mark_all_as_succeeded: bool,
        propagating_variance_flags: RelationComparisonResult,
    ) {
        let popped = &self.work.maybe_keys[maybe_start..self.work.maybe_count];
        if maybe_start > MAYBE_SCAN_LIMIT {
            for key in popped {
                self.work.maybe_keys_set.remove(key);
            }
        } else if self.work.maybe_count > MAYBE_SCAN_LIMIT {
            self.work.maybe_keys_set.clear();
        }
        if mark_all_as_succeeded {
            for key in popped {
                perf::bump(PerfCounter::RelationSets);
                self.st.relations.cache_mut(self.relation).insert_canonical(
                    key.clone(),
                    RelationComparisonResult::from_bits(
                        RelationComparisonResult::SUCCEEDED.bits()
                            | propagating_variance_flags.bits(),
                    ),
                );
                self.work.relation_count -= 1;
            }
        }
        self.work.maybe_count = maybe_start;
    }
}

impl<'a> CheckerState<'a> {
    // ---- relation-entry helpers ----

    /// tsc-port: isObjectLiteralType @6.0.3
    /// tsc-hash: c47c60152d783c315c9e05b4a0ca88eeafc1a6dd81e68f5db92af14310588f65
    /// tsc-span: _tsc.js:69244-69246
    pub fn is_object_literal_type(&self, ty: TypeId) -> bool {
        self.tables
            .object_flags_of(ty)
            .intersects(ObjectFlags::OBJECT_LITERAL)
    }

    /// tsc-port: isUnitType @6.0.3
    /// tsc-hash: 6e636909716f4ae0c717befd065338d9a01ff626a72801bdab9aa76a44aae2e8
    /// tsc-span: _tsc.js:67742-67744
    pub fn is_unit_type(&self, ty: TypeId) -> bool {
        self.tables.flags_of(ty).intersects(TypeFlags::UNIT)
    }

    /// tsc-port: isLiteralType @6.0.3
    /// tsc-hash: 9be296b7217cffdc581f6f6d9a2af5c9e29b1ab668b6a135bc64ab5b2906f774
    /// tsc-span: _tsc.js:67752-67754
    pub(crate) fn is_literal_type(&self, ty: TypeId) -> bool {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(TypeFlags::BOOLEAN) {
            return true;
        }
        if flags.intersects(TypeFlags::UNION) {
            if flags.intersects(TypeFlags::ENUM_LITERAL) {
                return true;
            }
            let TypeData::Union { types, .. } = self.tables.type_of(ty).data else {
                unreachable!("union flag implies union data");
            };
            let types = self.tables.list(types);
            return types.iter().all(|&t| self.is_unit_type(t));
        }
        self.is_unit_type(ty)
    }

    /// tsc-port: isWeakType @6.0.3
    /// tsc-hash: 1953585bcdc5c930273bb00a55255f46d4aec77870ba0b1ba4526e965052b8dc
    /// tsc-span: _tsc.js:67285-67297
    ///
    pub fn is_weak_type(&mut self, ty: TypeId) -> CheckResult<bool> {
        let flags = self.tables.flags_of(ty);
        // Tuple references resolve members through
        // resolveTypeReferenceMembers (M4 5.3); every tuple has the
        // required `length` property (createTupleTargetType
        // 61177-61185), so the weak verdict is false by construction.
        if self.tables.is_tuple_type(ty) {
            return Ok(false);
        }
        if flags.intersects(TypeFlags::OBJECT) {
            let mut members = self.structured_member_headers(ty)?;
            let resolved = self.members_of(members);
            if resolved.has_signatures() || !resolved.index_infos().is_empty() {
                return Ok(false);
            }
            // Only a reference can have a deferred header. For any other
            // object we already have the resolved member table.
            if self
                .tables
                .object_flags_of(ty)
                .intersects(ObjectFlags::REFERENCE)
            {
                if let Some(weak) = self.deferred_reference_is_weak(ty)? {
                    return Ok(weak);
                }
                members = self.resolve_structured_type_members(ty)?;
            }
            return Ok(self.has_only_optional_properties(ty, members));
        }
        if flags.intersects(TypeFlags::SUBSTITUTION) {
            let TypeData::Substitution(data) = self.tables.type_of(ty).data else {
                unreachable!("Substitution flag implies substitution data");
            };
            return self.is_weak_type(data.base_type);
        }
        if flags.intersects(TypeFlags::INTERSECTION) {
            let TypeData::Intersection { types } = self.tables.type_of(ty).data else {
                unreachable!("intersection flag implies intersection data");
            };
            let mut types = self.tables.cursor(types);
            while let Some(t) = types.next(&self.tables) {
                if !self.is_weak_type(t)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// tsc-port: hasCommonProperties @6.0.3
    /// tsc-hash: fa8485b4fc4b88a1b9d0c08aca138b7fb718b7a06b9cd790ad2e31d28cb70004
    /// tsc-span: _tsc.js:67298-67305
    pub fn has_common_properties(&mut self, source: TypeId, target: TypeId) -> CheckResult<bool> {
        let is_comparing_jsx_attributes = self
            .tables
            .object_flags_of(source)
            .intersects(ObjectFlags::JSX_ATTRIBUTES);
        for prop in self.get_properties_of_type(source)? {
            let name = self.binder.symbol(prop).escaped_name;
            if is_comparing_jsx_attributes && name.as_js().contains("-") {
                return Ok(true);
            }
            if self.is_known_property(target, name)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// getPropertiesOfType, M3 slice: object types read their resolved
    /// properties; primitives have no properties in the noLib world
    /// the probe shares with the oracle (getApparentType against
    /// missing globals resolves to the empty object type — M4 5.3
    /// makes this apparent-type-driven). Union/intersection property
    /// synthesis (createUnionOrIntersectionProperty) is 4.6/M4.
    /// tsc-port: getPropertiesOfType @6.0.3
    /// tsc-hash: 24909f78d7ea360522b5188e5af3c7b09613e4dc2e455ea321c4ec054b4d7576
    /// tsc-span: _tsc.js:58745-58748
    pub fn get_properties_of_type(&mut self, ty: TypeId) -> CheckResult<crate::state::SymbolIds> {
        self.get_properties_of_type_full(ty)
    }

    /// tsc-port: getTypeOfPropertyOfType @6.0.3
    /// tsc-hash: ddd47344f8b1b3d0de20c2241560a370790f21248f978ea95d10914e91566057
    /// tsc-span: _tsc.js:55803-55806
    ///
    /// A bare getPropertyOfType → getTypeOfSymbol with NO
    /// receiver-flags guard — getPropertyOfType itself hops through
    /// getReducedApparentType, so primitives and other non-structured
    /// receivers resolve their APPARENT-type members (string.length —
    /// the 6.6-review destructuring-assignment FP face: the old
    /// OBJECT|UNION|INTERSECTION pre-guard degraded the assigned type
    /// and manufactured a 2322 tsc never reports). The binder-flags
    /// VALUE re-filter is gone too: symbolIsValue already gates
    /// inside the property lookup.
    pub fn get_type_of_property_of_type(
        &mut self,
        ty: TypeId,
        name: impl NameKey,
    ) -> CheckResult<Option<TypeId>> {
        let name = name.name();
        self.get_type_of_property_of_type_full(ty, name)
    }

    /// tsc-port: typeHasCallOrConstructSignatures @6.0.3
    /// tsc-hash: c803fd3450a6f4d4aa94a768a66cb9b762c64228cf0591bff0a9d5e6715825d1
    /// tsc-span: _tsc.js:87834-87836
    pub fn type_has_call_or_construct_signatures(&mut self, ty: TypeId) -> CheckResult<bool> {
        if !self.tables.flags_of(ty).intersects(TypeFlags::OBJECT) {
            return Ok(false);
        }
        let members = self.resolve_structured_type_members(ty)?;
        let resolved = self.members_of(members);
        Ok(resolved.has_signatures())
    }

    /// The value-type of the applicable index info for a property
    /// name (getApplicableIndexInfoForName slice: string index catches
    /// every name, number index catches numeric names; symbol keys are
    /// late-bound names, M4). Unions/intersections read their OWN
    /// resolved members — resolveUnionTypeMembers synthesizes the
    /// intersected index infos (getUnionIndexInfos).
    /// tsc-port: getApplicableIndexInfoForName @6.0.3
    /// tsc-hash: f6b9b92223c2975ab3d55e4c1bc1acabbde0fdbf39ea15d47561f74bedf015b5
    /// tsc-span: _tsc.js:59479-59481
    pub fn get_applicable_index_info_for_name(
        &mut self,
        ty: TypeId,
        name: impl NameKey,
    ) -> CheckResult<Option<TypeId>> {
        Ok(self
            .get_applicable_index_info_for_name_info(ty, name)?
            .map(|info| info.value_type))
    }

    /// tsc-port: isKnownProperty @6.0.3
    /// tsc-hash: c928c9606661159d5023fee7846acf04060c6eb8ce6e98256afb823214df19ba
    /// tsc-span: _tsc.js:74826-74843
    ///
    /// The `isLateBoundName(name) && getIndexInfoOfType(target,
    /// string)` disjunct is live. `isComparingJsxAttributes` is owned
    /// by the callers because it depends on the source type; they
    /// admit hyphenated JSX names before this target-only recursion.
    pub fn is_known_property(&mut self, target: TypeId, name: impl NameKey) -> CheckResult<bool> {
        let name = name.name();
        let flags = self.tables.flags_of(target);
        if flags.intersects(TypeFlags::OBJECT) {
            // 74828: getPropertyOfObjectType — the symbolIsValue gate
            // FOLLOWS aliases (a module export-alias over a merged
            // type-only-import+const local is a value property; the
            // old inline members.get + VALUE-flags test dropped it
            // and fabricated 2353 on `typeof import(...)` targets) ‖
            // APPLICABLE index (the faithful isApplicableIndexType
            // probe — template-literal and symbol keys apply through
            // assignability, which the older STRING/NUMBER-flag
            // shortcut missed and fabricated excess verdicts on
            // `[key: \`s${string}\`]` targets) ‖ the late-bound-name-
            // over-string-index back-compat disjunct.
            let has_property = self.get_property_of_object_type(target, name)?.is_some();
            if has_property
                || self
                    .get_applicable_index_info_for_name_info(target, name)?
                    .is_some()
            {
                return Ok(true);
            }
            if name.starts_with(tsc_types::InternalSymbolName::LATE_BOUND_PREFIX) {
                let string = self.tables.intrinsics.string;
                if self.get_index_info_of_type(target, string)?.is_some() {
                    return Ok(true);
                }
            }
        }
        if flags.intersects(TypeFlags::SUBSTITUTION) {
            let TypeData::Substitution(data) = self.tables.type_of(target).data else {
                unreachable!("Substitution flag implies substitution data");
            };
            return self.is_known_property(data.base_type, name);
        }
        if flags.intersects(TypeFlags::UNION_OR_INTERSECTION)
            && self.is_excess_property_check_target(target)
        {
            let members = match &self.tables.type_of(target).data {
                TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
                TypeData::Intersection { types } => self.tables.list(*types).to_vec(),
                _ => Vec::new(),
            };
            for t in members {
                if self.is_known_property(t, name)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// tsc-port: isExcessPropertyCheckTarget @6.0.3
    /// tsc-hash: 07112f77b564ce3b0cbfa4d2e8d92bd344306e716e3ef034c088cb2295432496
    /// tsc-span: _tsc.js:74844-74846
    pub fn is_excess_property_check_target(&self, ty: TypeId) -> bool {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(TypeFlags::OBJECT) {
            return !self
                .tables
                .object_flags_of(ty)
                .intersects(ObjectFlags::OBJECT_LITERAL_PATTERN_WITH_COMPUTED_PROPERTIES);
        }
        if flags.intersects(TypeFlags::NON_PRIMITIVE) {
            return true;
        }
        if flags.intersects(TypeFlags::SUBSTITUTION) {
            let TypeData::Substitution(data) = &self.tables.type_of(ty).data else {
                unreachable!("Substitution flag implies substitution data");
            };
            return self.is_excess_property_check_target(data.base_type);
        }
        if flags.intersects(TypeFlags::UNION) {
            let TypeData::Union { types, .. } = self.tables.type_of(ty).data else {
                unreachable!("union flag implies union data");
            };
            let types = self.tables.list(types);
            return types
                .iter()
                .any(|&t| self.is_excess_property_check_target(t));
        }
        if flags.intersects(TypeFlags::INTERSECTION) {
            let TypeData::Intersection { types } = self.tables.type_of(ty).data else {
                unreachable!("intersection flag implies intersection data");
            };
            let types = self.tables.list(types);
            return types
                .iter()
                .all(|&t| self.is_excess_property_check_target(t));
        }
        false
    }

    /// tsc-port: isTypeSubsetOf @6.0.3
    /// tsc-hash: cff054b83e62f92ea64e2e70f22fb901c4de67ce2f26f1719c2090d434fb0f65
    /// tsc-span: _tsc.js:69962-69964
    ///
    /// tsc-port: isTypeSubsetOfUnion @6.0.3
    /// tsc-hash: e640160f7bf31f88a27cfa98387ab7365e3b441e08e33396b3121f5d9461ecaf
    /// tsc-span: _tsc.js:69965-69978
    ///
    /// Fallible since the 6.3 joins (their subtypeReduction test is
    /// the first load-bearing consumer): the EnumLike base-type arm
    /// (69974-69976) resolves the parent enum's declared type through
    /// getBaseTypeOfEnumLikeType (&mut + fallible).
    pub fn is_type_subset_of(&mut self, source: TypeId, target: TypeId) -> CheckResult<bool> {
        if source == target || self.tables.flags_of(source).intersects(TypeFlags::NEVER) {
            return Ok(true);
        }
        if !self.tables.flags_of(target).intersects(TypeFlags::UNION) {
            return Ok(false);
        }
        if self.tables.flags_of(source).intersects(TypeFlags::UNION) {
            // Every member of the source in the target: one forward walk
            // of two lists in this checker's order, or a search per member.
            let ctx = crate::type_order::order_ctx!(self);
            return Ok(self
                .tables
                .union_members_subset(ctx.order(), source, target));
        }
        if self
            .tables
            .flags_of(source)
            .intersects(TypeFlags::ENUM_LIKE)
            && self.get_base_type_of_enum_like_type(source)? == target
        {
            return Ok(true);
        }
        let TypeData::Union {
            types: target_types,
            ..
        } = &self.tables.type_of(target).data
        else {
            unreachable!("union flag implies union data");
        };
        let ctx = crate::type_order::order_ctx!(self);
        Ok(tsc_types::type_order::contains_type(
            &self.tables,
            ctx.order(),
            self.tables.list(*target_types),
            source,
        ))
    }

    /// tsc-port: isEmptyObjectType @6.0.3
    /// tsc-hash: 3c1001f65e3ebe1f4b8362dce6b6cb1ee18638b6444af9a62b651808c112c9a5
    /// tsc-span: _tsc.js:64647-64649
    pub fn is_empty_object_type(&mut self, ty: TypeId) -> CheckResult<bool> {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(TypeFlags::OBJECT) && self.is_generic_mapped_type_state(ty)? {
            return Ok(false);
        }
        // Tuples carry at least the `length` property — never empty
        // (member resolution for references is M4 5.3).
        if self.tables.is_tuple_type(ty) {
            return Ok(false);
        }
        if flags.intersects(TypeFlags::OBJECT) {
            let members = self.structured_member_headers(ty)?;
            let resolved = self.members_of(members);
            if resolved.has_signatures() || !resolved.index_infos().is_empty() {
                return Ok(false);
            }
            return Ok(!self.structured_type_has_properties(ty)?);
        }
        if flags.intersects(TypeFlags::NON_PRIMITIVE) {
            return Ok(true);
        }
        if flags.intersects(TypeFlags::UNION) {
            let TypeData::Union { types, .. } = self.tables.type_of(ty).data else {
                unreachable!("union flag implies union data");
            };
            let types = self.tables.list_copy(types);
            for t in types.iter() {
                if self.is_empty_object_type(*t)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        if flags.intersects(TypeFlags::INTERSECTION) {
            let TypeData::Intersection { types } = self.tables.type_of(ty).data else {
                unreachable!("intersection flag implies intersection data");
            };
            let types = self.tables.list_copy(types);
            for t in types.iter() {
                if !self.is_empty_object_type(*t)? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// tsc-port: filterPrimitivesIfContainsNonPrimitive @6.0.3
    /// tsc-hash: c075a9b738b739e48b0722e99e35369f201b1df2a15cca9f79228c597960b891
    /// tsc-span: _tsc.js:90509-90517
    pub fn filter_primitives_if_contains_non_primitive(&mut self, ty: TypeId) -> TypeId {
        let maybe_non_primitive = match &self.tables.type_of(ty).data {
            TypeData::Union { types, .. } => self
                .tables
                .list(*types)
                .iter()
                .any(|&t| self.tables.flags_of(t).intersects(TypeFlags::NON_PRIMITIVE)),
            _ => self
                .tables
                .flags_of(ty)
                .intersects(TypeFlags::NON_PRIMITIVE),
        };
        if maybe_non_primitive {
            let result = self.tables.filter_type(ty, |tables, t| {
                !tables.flags_of(t).intersects(TypeFlags::PRIMITIVE)
            });
            if !self.tables.flags_of(result).intersects(TypeFlags::NEVER) {
                return result;
            }
        }
        ty
    }

    /// tsc-port: getRegularTypeOfObjectLiteral @6.0.3
    /// tsc-hash: ba6c91001232662c53f26b817dbbb93bd01295b1301268a1e9906c4d8bd7be24
    /// tsc-span: _tsc.js:67923-67938
    ///
    /// transformTypeOfMembers (67914-67922) is inlined: property types
    /// recurse through getRegularTypeOfObjectLiteral, unchanged
    /// properties keep their symbol (createSymbolWithType only on
    /// change). Call/construct signatures and index infos carry over
    /// from the resolved source. The regular twin is memoized beside the
    /// type like tsgo's cachedTypes[RegularObjectLiteral] (object records
    /// carry no regular-type word).
    #[inline]
    pub fn get_regular_type_of_object_literal(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if !self
            .tables
            .object_flags_of(ty)
            .contains(ObjectFlags::OBJECT_LITERAL | ObjectFlags::FRESH_LITERAL)
        {
            return Ok(ty);
        }
        self.get_regular_type_of_object_literal_worker(ty)
    }

    #[inline(never)]
    pub fn get_regular_type_of_object_literal_worker(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if !(self.is_object_literal_type(ty)
            && self
                .tables
                .object_flags_of(ty)
                .intersects(ObjectFlags::FRESH_LITERAL))
        {
            return Ok(ty);
        }
        if let Some(&regular) = self.regular_object_literal_types.get(&ty) {
            return Ok(regular);
        }
        let resolved = self.resolve_structured_type_members(ty)?;
        let mut members = tsc_binder::SymbolTable::default();
        let mut properties: Vec<tsc_binder::SymbolId> = Vec::new();
        for property in self.members_of(resolved).properties.clone() {
            let original = self.get_type_of_symbol(property)?;
            let updated = self.get_regular_type_of_object_literal(original)?;
            let member = if updated == original {
                property
            } else {
                self.create_symbol_with_type(property, Some(updated))
            };
            let name = self.binder.symbol(member).escaped_name;
            members.insert(name, member);
            properties.push(member);
        }
        let source_members = self.members_of(resolved);
        self.order_named_members_if_stable(&mut properties, self.tables.type_of(ty).symbol);
        let members_id = self.alloc_members(crate::state::ResolvedMembers::new(
            self.member_table_source(&members),
            properties,
            source_members.call_signatures().to_vec(),
            source_members.construct_signatures().to_vec(),
            source_members.index_infos().to_vec(),
        ));
        let symbol = self.tables.type_of(ty).symbol;
        let regular = self
            .tables
            .create_type(TypeFlags::OBJECT, TypeData::PLAIN_OBJECT);
        let object_flags =
            self.tables.object_flags_of(ty).bits() & !ObjectFlags::FRESH_LITERAL.bits();
        self.tables.type_mut(regular).object_flags = ObjectFlags::from_bits(object_flags);
        self.tables.type_mut(regular).symbol = symbol;
        self.links
            .set_fresh_type_members(regular, crate::links::LinkSlot::Resolved(members_id));
        self.regular_object_literal_types.insert(ty, regular);
        Ok(regular)
    }

    // ---- union key-property machinery (69587-69634) ----

    /// tsc-port: getKeyPropertyName @6.0.3
    /// tsc-hash: 19ca365a85f004645438b49e9e34c0daafde7967e5b56be95b0c6b1ab809f3d8
    /// tsc-span: _tsc.js:69612-69624
    ///
    /// tsc-port: mapTypesByKeyProperty @6.0.3
    /// tsc-hash: 7c3609e0c956d059e800b32aba8a8dfab76f6cabe97ff557d758b46325fef232
    /// tsc-span: _tsc.js:69587-69611
    ///
    /// The keyPropertyName/constituentMap caches live on TypeLinks
    /// (tsc stores them on the union type object). M5's discriminant
    /// narrowing reuses this machinery.
    pub(crate) fn get_key_property_name(
        &mut self,
        union: TypeId,
    ) -> CheckResult<Option<EscapedName>> {
        if let Some(cached) = self
            .links
            .type_cold()
            .union_key_property
            .get(union)
            .resolved()
        {
            return Ok(cached.name);
        }
        let TypeData::Union { types, .. } = self.tables.type_of(union).data else {
            unreachable!("union flag implies union data");
        };
        let types = self.tables.list_copy(types);
        let object_like = TypeFlags::from_bits(
            TypeFlags::OBJECT.bits() | TypeFlags::INSTANTIABLE_NON_PRIMITIVE.bits(),
        );
        if types.len() < 10
            || self
                .tables
                .object_flags_of(union)
                .intersects(ObjectFlags::PRIMITIVE_UNION)
            || types
                .iter()
                .filter(|&&t| self.tables.flags_of(t).intersects(object_like))
                .count()
                < 10
        {
            return Ok(None);
        }
        let mut key_property_name = None;
        'outer: for &t in types.iter() {
            if self.tables.flags_of(t).intersects(object_like) {
                for prop in self.get_properties_of_type(t)? {
                    let prop_type = self.get_type_of_symbol(prop)?;
                    if self.is_unit_type(prop_type) {
                        key_property_name = Some(self.binder.symbol(prop).escaped_name);
                        break 'outer;
                    }
                }
            }
        }
        let map = match &key_property_name {
            Some(name) => self.map_types_by_key_property(&types, &name.clone())?,
            None => None,
        };
        let resolved_name = if map.is_some() {
            key_property_name
        } else {
            None
        };
        self.links.set_type_union_key_property(
            union,
            crate::links::UnionKeyProperty {
                name: resolved_name,
                constituent_map: map,
            },
        );
        Ok(resolved_name)
    }

    fn map_types_by_key_property(
        &mut self,
        types: &[TypeId],
        name: &EscapedName,
    ) -> CheckResult<Option<rustc_hash::FxHashMap<TypeId, TypeId>>> {
        let mut map = rustc_hash::FxHashMap::default();
        let mut count = 0usize;
        let object_like = TypeFlags::from_bits(
            TypeFlags::OBJECT.bits()
                | TypeFlags::INTERSECTION.bits()
                | TypeFlags::INSTANTIABLE_NON_PRIMITIVE.bits(),
        );
        let unknown = self.tables.intrinsics.unknown;
        for &ty in types {
            if self.tables.flags_of(ty).intersects(object_like) {
                let Some(discriminant) = self.get_type_of_property_of_type(ty, name)? else {
                    return Ok(None);
                };
                if !self.is_literal_type(discriminant) {
                    return Ok(None);
                }
                let mut duplicate = false;
                let constituents = if self
                    .tables
                    .flags_of(discriminant)
                    .intersects(TypeFlags::UNION)
                {
                    match &self.tables.type_of(discriminant).data {
                        TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
                        _ => vec![discriminant],
                    }
                } else {
                    vec![discriminant]
                };
                for t in constituents {
                    let regular = self.regular_type_of_literal_type(t);
                    match map.get(&regular).copied() {
                        None => {
                            map.insert(regular, ty);
                        }
                        Some(existing) if existing != unknown => {
                            map.insert(regular, unknown);
                            duplicate = true;
                        }
                        Some(_) => {}
                    }
                }
                if !duplicate {
                    count += 1;
                }
            }
        }
        Ok(if count >= 10 && count * 2 >= types.len() {
            Some(map)
        } else {
            None
        })
    }

    /// tsc-port: getConstituentTypeForKeyType @6.0.3
    /// tsc-hash: 4359544adbcb805ecf85f0af3cfc44554a4fb7c49aa520d6af4971018d006671
    /// tsc-span: _tsc.js:69625-69629
    ///
    /// tsc-port: getMatchingUnionConstituentForType @6.0.3
    /// tsc-hash: 0390be57e7781c489ec22c638ca6a5945b2dac5ce311681580c4d938a945dbab
    /// tsc-span: _tsc.js:69630-69634
    pub fn get_matching_union_constituent_for_type(
        &mut self,
        union: TypeId,
        ty: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        let Some(key_property_name) = self.get_key_property_name(union)? else {
            return Ok(None);
        };
        let Some(prop_type) = self.get_type_of_property_of_type(ty, key_property_name)? else {
            return Ok(None);
        };
        self.get_constituent_type_for_key_type(union, prop_type)
    }

    /// tsc-port: getBestMatchingType @6.0.3
    /// tsc-hash: 55400b7c8e35bc7e68c2d9d3e1f0f86d37e1827c9458115a807aea677ebdc311
    /// tsc-span: _tsc.js:67256-67258
    ///
    /// Every port caller passes tsc's default comparator
    /// (compareTypesAssignable) — the discriminate leg's hardcoded
    /// assignable probe matches it.
    pub(crate) fn get_best_matching_type(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        // W2c: the first matching constituent of a union target wins
        // (display-class structural choice; the next published elaboration
        // adopts it; borrowed member slice, guard and tables are disjoint
        // fields, no clone).
        if let TypeData::Union { types, .. } = &self.tables.type_of(target).data {
            self.order_guard.note_structural(
                crate::order_guard::OrderReason::BEST_MATCH,
                self.tables.list(*types).iter().copied(),
            );
        }
        if let Some(matched) = self.find_matching_discriminant_type(source, target)? {
            return Ok(Some(matched));
        }
        if let Some(matched) =
            self.find_matching_type_reference_or_type_alias_reference(source, target)?
        {
            return Ok(Some(matched));
        }
        if let Some(matched) = self.find_best_type_for_object_literal(source, target)? {
            return Ok(Some(matched));
        }
        if let Some(matched) = self.find_best_type_for_invokable(source, target)? {
            return Ok(Some(matched));
        }
        self.find_most_overlappy_type(source, target)
    }

    /// tsc-port: findMatchingDiscriminantType @6.0.3
    /// tsc-hash: e07652728870af7f3805be6bccca52c6ee84e585ffe0f0357a2c25c15d97a973
    /// tsc-span: _tsc.js:90518-90536
    fn find_matching_discriminant_type(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        if !self.tables.flags_of(target).intersects(TypeFlags::UNION)
            || !self
                .tables
                .flags_of(source)
                .intersects(TypeFlags::from_bits(
                    TypeFlags::INTERSECTION.bits() | TypeFlags::OBJECT.bits(),
                ))
        {
            return Ok(None);
        }
        if let Some(matched) = self.get_matching_union_constituent_for_type(target, source)? {
            return Ok(Some(matched));
        }
        let source_properties = self.get_properties_of_type(source)?;
        if let Some(filtered) = self.find_discriminant_properties(&source_properties, target)? {
            let discriminators: Vec<(crate::contextual::ContextualDiscriminator, EscapedName)> =
                filtered
                    .iter()
                    .map(|&property| {
                        (
                            crate::contextual::ContextualDiscriminator::SymbolType(property),
                            self.binder.symbol(property).escaped_name,
                        )
                    })
                    .collect();
            let discriminated =
                self.discriminate_type_by_discriminable_items_contextual(target, &discriminators)?;
            if discriminated != target {
                return Ok(Some(discriminated));
            }
        }
        Ok(None)
    }

    /// tsc-port: findMatchingTypeReferenceOrTypeAliasReference @6.0.3
    /// tsc-hash: 1847d71a6dfc31dc5290a33caa3de1f7c1f140a195650f4b69bccd692c40297a
    /// tsc-span: _tsc.js:90459-90475
    fn find_matching_type_reference_or_type_alias_reference(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        let source_object_flags = self.tables.object_flags_of(source);
        if !source_object_flags.intersects(ObjectFlags::from_bits(
            ObjectFlags::REFERENCE.bits() | ObjectFlags::ANONYMOUS.bits(),
        )) || !self.tables.flags_of(target).intersects(TypeFlags::UNION)
        {
            return Ok(None);
        }
        let members = match &self.tables.type_of(target).data {
            TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
            _ => return Ok(None),
        };
        for member in members {
            if !self.tables.flags_of(member).intersects(TypeFlags::OBJECT) {
                continue;
            }
            let overlap_bits =
                source_object_flags.bits() & self.tables.object_flags_of(member).bits();
            let overlap = ObjectFlags::from_bits(overlap_bits);
            if overlap.intersects(ObjectFlags::REFERENCE) {
                if self.tables.reference_target(source) == self.tables.reference_target(member) {
                    return Ok(Some(member));
                }
                continue;
            }
            if overlap.intersects(ObjectFlags::ANONYMOUS) {
                let source_alias = self.tables.alias_symbol(source);
                if source_alias.is_some() && source_alias == self.tables.alias_symbol(member) {
                    return Ok(Some(member));
                }
            }
        }
        Ok(None)
    }

    /// tsc-port: findBestTypeForObjectLiteral @6.0.3
    /// tsc-hash: 9db08832a3062521059e4b1caf8d1827d8c5a036f0e08c4716b2df0c1f13e2ee
    /// tsc-span: _tsc.js:90476-90480
    fn find_best_type_for_object_literal(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        if !self
            .tables
            .object_flags_of(source)
            .intersects(ObjectFlags::OBJECT_LITERAL)
        {
            return Ok(None);
        }
        let some_array_like =
            self.some_type_result(target, |state, t| state.is_array_like_type(t))?;
        if !some_array_like {
            return Ok(None);
        }
        let members = match &self.tables.type_of(target).data {
            TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
            _ => vec![target],
        };
        for member in members {
            if !self.is_array_like_type(member)? {
                return Ok(Some(member));
            }
        }
        Ok(None)
    }

    /// tsc-port: findBestTypeForInvokable @6.0.3
    /// tsc-hash: b1d7905e38c6704a710b063e4d9481ef8f865537d9c2d8a9bdb89728e8453d9b
    /// tsc-span: _tsc.js:90481-90487
    fn find_best_type_for_invokable(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        let mut kind = crate::state::SignatureKind::Call;
        let has_signatures = !self.get_signatures_of_type(source, kind)?.is_empty() || {
            kind = crate::state::SignatureKind::Construct;
            !self.get_signatures_of_type(source, kind)?.is_empty()
        };
        if !has_signatures {
            return Ok(None);
        }
        let members = match &self.tables.type_of(target).data {
            TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
            _ => vec![target],
        };
        for member in members {
            if !self.get_signatures_of_type(member, kind)?.is_empty() {
                return Ok(Some(member));
            }
        }
        Ok(None)
    }

    /// tsc-port: findMostOverlappyType @6.0.3
    /// tsc-hash: aa5ef16a3808753183c878e4723aac30b027e09880f2ec84b43b1074a2581921
    /// tsc-span: _tsc.js:90488-90508
    ///
    /// `>=` on the unit count keeps the LAST best match, as written.
    fn find_most_overlappy_type(
        &mut self,
        source: TypeId,
        target: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        let primitive_mask = TypeFlags::from_bits(
            TypeFlags::PRIMITIVE.bits() | TypeFlags::INSTANTIABLE_PRIMITIVE.bits(),
        );
        if self.tables.flags_of(source).intersects(primitive_mask) {
            return Ok(None);
        }
        let members = match &self.tables.type_of(target).data {
            TypeData::Union { types, .. } => self.tables.list(*types).to_vec(),
            _ => vec![target],
        };
        let mut best_match = None;
        let mut matching_count = 0usize;
        for member in members {
            if self.tables.flags_of(member).intersects(primitive_mask) {
                continue;
            }
            let source_index = self.get_index_type(source, tsc_types::IndexFlags::NONE)?;
            let member_index = self.get_index_type(member, tsc_types::IndexFlags::NONE)?;
            let overlap = self.get_intersection_type(
                &[source_index, member_index],
                tsc_types::IntersectionFlags::NONE,
            )?;
            let overlap_flags = self.tables.flags_of(overlap);
            if overlap_flags.intersects(TypeFlags::INDEX) {
                return Ok(Some(member));
            }
            if self.is_unit_type(overlap) || overlap_flags.intersects(TypeFlags::UNION) {
                let len = if overlap_flags.intersects(TypeFlags::UNION) {
                    match &self.tables.type_of(overlap).data {
                        TypeData::Union { types, .. } => self
                            .tables
                            .list(*types)
                            .iter()
                            .filter(|&&t| self.is_unit_type(t))
                            .count(),
                        _ => 0,
                    }
                } else {
                    1
                };
                if len >= matching_count {
                    best_match = Some(member);
                    matching_count = len;
                }
            }
        }
        Ok(best_match)
    }

    /// tsc-port: getConstituentTypeForKeyType @6.0.3 (shared tail)
    /// tsc-hash: 4359544adbcb805ecf85f0af3cfc44554a4fb7c49aa520d6af4971018d006671
    /// tsc-span: _tsc.js:69625-69629
    ///
    /// getKeyPropertyName must have populated the constituent map (the
    /// two callers read it first).
    pub(crate) fn get_constituent_type_for_key_type(
        &mut self,
        union: TypeId,
        key_type: TypeId,
    ) -> CheckResult<Option<TypeId>> {
        let key = self.regular_type_of_literal_type(key_type);
        let unknown = self.tables.intrinsics.unknown;
        let result = self
            .links
            .type_cold()
            .union_key_property
            .get(union)
            .resolved()
            .and_then(|cached| {
                cached
                    .constituent_map
                    .as_ref()
                    .and_then(|m| m.get(&key).copied())
            });
        Ok(result.filter(|&r| r != unknown))
    }

    // ---- recursion depth (checker-key §1.3) ----

    /// tsgo-port: Checker.isDeeplyNestedType @7.1 (checker/relater.go:766-795)
    ///
    /// maxDepth defaults to 3 (greenfield §4.7's "5" was the audited
    /// erratum).
    #[inline]
    pub fn is_deeply_nested_type(
        &mut self,
        ty: TypeId,
        stack: &[TypeId],
        depth: usize,
        max_depth: usize,
    ) -> CheckResult<bool> {
        if depth < max_depth {
            return Ok(false);
        }
        self.is_deeply_nested_type_worker(ty, stack, depth, max_depth)
    }

    #[inline(never)]
    fn is_deeply_nested_type_worker(
        &mut self,
        ty: TypeId,
        stack: &[TypeId],
        depth: usize,
        max_depth: usize,
    ) -> CheckResult<bool> {
        let target = self.get_recursion_identity_target(ty)?;
        let members = match self.tables.type_of(target).data {
            TypeData::Intersection { types } => Some(self.tables.list(types).to_vec()),
            _ => None,
        };
        if let Some(members) = members {
            for member in members {
                if self.is_deeply_nested_type(member, stack, depth, max_depth)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let identity = self.get_recursion_identity_from_target(target);
        let mut count = 0usize;
        let mut last_type_id = 0u32;
        for &t in stack.iter().take(depth) {
            if self.has_matching_recursion_identity(t, identity)? {
                // Only an occurrence with a higher type id than the one
                // before counts: higher ids are newer instantiations.
                if t.index() >= last_type_id {
                    count += 1;
                    if count >= max_depth {
                        return Ok(true);
                    }
                }
                last_type_id = t.index();
            }
        }
        Ok(false)
    }

    /// tsrs R4.18: same walk and type-id ordering, but each relation entry
    /// keeps its identity after the first walk that actually reaches it.
    #[inline]
    pub(crate) fn is_deeply_nested_on_stack(
        &mut self,
        ty: TypeId,
        stack: &[RelationStackEntry],
        depth: usize,
        max_depth: usize,
    ) -> CheckResult<bool> {
        if depth < max_depth {
            return Ok(false);
        }
        self.walk_deeply_nested_stack(ty, stack, depth, max_depth)
    }

    #[inline(never)]
    fn walk_deeply_nested_stack(
        &mut self,
        ty: TypeId,
        stack: &[RelationStackEntry],
        depth: usize,
        max_depth: usize,
    ) -> CheckResult<bool> {
        let target = self.get_recursion_target(ty)?;
        if let Some(top) = stack.get(depth - 1).filter(|entry| entry.ty == ty) {
            top.identity.set(target.packed());
        }
        let identity = match target {
            RecursionTarget::Identity(identity) => identity,
            RecursionTarget::Intersection(target) => {
                let TypeData::Intersection { types } = self.tables.type_of(target).data else {
                    unreachable!()
                };
                let mut types = self.tables.cursor(types);
                while let Some(member) = types.next(&self.tables) {
                    if self.walk_deeply_nested_stack(member, stack, depth, max_depth)? {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
        };
        let wanted = RecursionTarget::Identity(identity).packed();
        let mut count = 0;
        let mut last_type_id = 0;
        for entry in stack.iter().take(depth) {
            let mut key = entry.identity.get();
            if key == StackIdentity::UNSET {
                key = self.get_recursion_target(entry.ty)?.packed();
                entry.identity.set(key);
            }
            let matches = if let Some(target) = key.intersection() {
                self.intersection_has_matching_recursion_identity(target, identity)?
            } else {
                key == wanted
            };
            if matches {
                if entry.ty.index() >= last_type_id {
                    count += 1;
                    if count >= max_depth {
                        return Ok(true);
                    }
                }
                last_type_id = entry.ty.index();
            }
        }
        Ok(false)
    }

    #[inline(always)]
    fn get_recursion_target(&mut self, ty: TypeId) -> CheckResult<RecursionTarget> {
        let target = self.get_recursion_identity_target(ty)?;
        Ok(
            if self
                .tables
                .flags_of(target)
                .intersects(TypeFlags::INTERSECTION)
            {
                RecursionTarget::Intersection(target)
            } else {
                RecursionTarget::Identity(self.get_recursion_identity_from_target(target))
            },
        )
    }

    /// tsrs H3.4, preserving the original short circuit: publish a complete
    /// identity list only after a walk has reached every constituent. A hit
    /// before that leaves later mapped modifiers untouched, as in tsgo.
    fn intersection_has_matching_recursion_identity(
        &mut self,
        target: TypeId,
        identity: RecursionIdentity,
    ) -> CheckResult<bool> {
        if let Some(keys) = self.intersection_recursion_ids.get(&target) {
            return Ok(keys.contains(&identity));
        }
        let mut keys = Vec::new();
        if self.collect_intersection_recursion_identities(target, identity, &mut keys)? {
            return Ok(true);
        }
        self.intersection_recursion_ids.insert(target, keys.into());
        Ok(false)
    }

    fn collect_intersection_recursion_identities(
        &mut self,
        target: TypeId,
        identity: RecursionIdentity,
        keys: &mut Vec<RecursionIdentity>,
    ) -> CheckResult<bool> {
        let TypeData::Intersection { types } = self.tables.type_of(target).data else {
            unreachable!()
        };
        let mut types = self.tables.cursor(types);
        while let Some(member) = types.next(&self.tables) {
            match self.get_recursion_target(member)? {
                RecursionTarget::Intersection(target) => {
                    if let Some(cached) = self.intersection_recursion_ids.get(&target) {
                        if cached.contains(&identity) {
                            return Ok(true);
                        }
                        keys.extend_from_slice(cached);
                    } else if self
                        .collect_intersection_recursion_identities(target, identity, keys)?
                    {
                        return Ok(true);
                    }
                }
                RecursionTarget::Identity(key) => {
                    if key == identity {
                        return Ok(true);
                    }
                    keys.push(key);
                }
            }
        }
        Ok(false)
    }

    /// tsgo-port: hasMatchingRecursionIdentity @7.1
    /// (checker/relater.go:797-808)
    #[inline]
    fn has_matching_recursion_identity(
        &mut self,
        ty: TypeId,
        identity: RecursionIdentity,
    ) -> CheckResult<bool> {
        match self.get_recursion_target(ty)? {
            RecursionTarget::Intersection(target) => {
                self.intersection_has_matching_recursion_identity(target, identity)
            }
            RecursionTarget::Identity(key) => Ok(key == identity),
        }
    }

    /// tsgo-port: getRecursionIdentity @7.1 (checker/relater.go:810-812)
    #[inline(always)]
    pub(crate) fn get_recursion_identity(&mut self, ty: TypeId) -> CheckResult<RecursionIdentity> {
        let target = self.get_recursion_identity_target(ty)?;
        Ok(self.get_recursion_identity_from_target(target))
    }

    /// tsgo-port: getRecursionIdentityTarget @7.1 (checker/relater.go:814-832)
    ///
    /// The type whose identity stands for `ty`: the object type of an
    /// indexed access (the `T` of `T[K]`), and the deepest modifiers type
    /// with a symbol under nested instantiated mapped types, so that mapped
    /// types applied to written object literals keep distinct identities.
    /// tsc 6.0 unwrapped mapped types only in isDeeplyNestedType and
    /// hasMatchingRecursionIdentity, and identified an indexed access by its
    /// leftmost object type itself.
    ///
    /// The entry answers the common case (neither an indexed access nor an
    /// instantiated mapped type: the type itself) without the worker's frame.
    #[inline(always)]
    fn get_recursion_identity_target(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if !self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::INDEXED_ACCESS)
            && !self
                .tables
                .object_flags_of(ty)
                .contains(ObjectFlags::INSTANTIATED_MAPPED)
        {
            return Ok(ty);
        }
        self.get_recursion_identity_target_worker(ty)
    }

    #[inline(never)]
    fn get_recursion_identity_target_worker(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if self
            .tables
            .flags_of(ty)
            .intersects(TypeFlags::INDEXED_ACCESS)
        {
            let TypeData::IndexedAccess { object_type, .. } = self.tables.type_of(ty).data else {
                unreachable!("indexed-access flag implies indexed-access data");
            };
            return self.get_recursion_identity_target(object_type);
        }
        if self
            .tables
            .object_flags_of(ty)
            .contains(ObjectFlags::INSTANTIATED_MAPPED)
        {
            let target = self.get_modifiers_type_from_mapped_type(ty)?;
            let has_symbol = self.tables.type_of(target).symbol.is_some()
                || match &self.tables.type_of(target).data {
                    TypeData::Intersection { types } => self
                        .tables
                        .list(*types)
                        .iter()
                        .any(|&member| self.tables.type_of(member).symbol.is_some()),
                    _ => false,
                };
            if has_symbol {
                return self.get_recursion_identity_target(target);
            }
        }
        Ok(ty)
    }

    /// tsgo-port: getRecursionIdentityFromTarget @7.1
    /// (checker/relater.go:834-870)
    ///
    /// tsc's identity is a node/symbol/type object; here it is a
    /// discriminated key. A type reference that the resolution of a type
    /// node created (`FROM_TYPE_NODE`) is its own identity: such a
    /// reference cannot be the source of generative recursion before it is
    /// instantiated, so `Inner[]`, `Mid[]` and `Leaf[]` written in three
    /// nested type aliases are not three instantiations of `Array`
    /// (deeplyNestedArrayTypes). A type parameter without a symbol is its
    /// own identity as well; tsc 6.0 gave all of them `undefined`.
    #[inline(always)]
    fn get_recursion_identity_from_target(&self, ty: TypeId) -> RecursionIdentity {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(TypeFlags::OBJECT) && !self.is_object_or_array_literal_type(ty) {
            let object_flags = self.tables.object_flags_of(ty);
            if object_flags.intersects(ObjectFlags::REFERENCE) {
                if let Some(node) = self.type_deferred_node(ty) {
                    return RecursionIdentity::Node(node);
                }
            }
            if !object_flags.intersects(ObjectFlags::FROM_TYPE_NODE) {
                if let Some(symbol) = self.tables.type_of(ty).symbol {
                    let is_anonymous_class = object_flags.intersects(ObjectFlags::ANONYMOUS)
                        && self
                            .binder
                            .symbol(symbol)
                            .flags
                            .intersects(SymbolFlags::CLASS);
                    if !is_anonymous_class {
                        return RecursionIdentity::Symbol(symbol);
                    }
                }
                if self.tables.is_tuple_type(ty) {
                    return RecursionIdentity::Type(self.tables.reference_target(ty));
                }
            }
        }
        if flags.intersects(TypeFlags::TYPE_PARAMETER) {
            if let Some(symbol) = self.tables.type_of(ty).symbol {
                return RecursionIdentity::Symbol(symbol);
            }
        }
        if flags.intersects(TypeFlags::CONDITIONAL) {
            let TypeData::Conditional(data) = &self.tables.type_of(ty).data else {
                unreachable!("conditional flag implies conditional data");
            };
            let data = *self.tables.conditional_data(*data);
            return RecursionIdentity::ConditionalRoot(data.root);
        }
        RecursionIdentity::Type(ty)
    }

    /// tsc-port: isObjectOrArrayLiteralType @6.0.3
    /// tsc-hash: 2f6e12ed8f0ca0b50d8b2fabfa434997cb2255b1a32dde6bb48f35f60df0bc59
    /// tsc-span: _tsc.js:69247-69249
    pub(crate) fn is_object_or_array_literal_type(&self, ty: TypeId) -> bool {
        self.tables
            .object_flags_of(ty)
            .intersects(ObjectFlags::from_bits(
                ObjectFlags::OBJECT_LITERAL.bits() | ObjectFlags::ARRAY_LITERAL.bits(),
            ))
    }
}

impl<'a> CheckerState<'a> {
    /// tsc-port: getBaseTypeOfLiteralType @6.0.3
    /// tsc-hash: c16f94f06e54359337919a8bc85571e3f9f6017fc573396231819c88a0d6de60
    /// tsc-span: _tsc.js:67755-67757
    ///
    /// The union arm maps members (tsc's `B{id}` cachedTypes entry is
    /// a perf cache, not semantics).
    pub fn get_base_type_of_literal_type(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        let flags = self.tables.flags_of(ty);
        if flags.intersects(TypeFlags::ENUM_LIKE) {
            return self.get_base_type_of_enum_like_type(ty);
        }
        if flags.intersects(TypeFlags::from_bits(
            TypeFlags::STRING_LITERAL.bits()
                | TypeFlags::TEMPLATE_LITERAL.bits()
                | TypeFlags::STRING_MAPPING.bits(),
        )) {
            return Ok(self.tables.intrinsics.string);
        }
        if flags.intersects(TypeFlags::NUMBER_LITERAL) {
            return Ok(self.tables.intrinsics.number);
        }
        if flags.intersects(TypeFlags::BIG_INT_LITERAL) {
            return Ok(self.tables.intrinsics.bigint);
        }
        if flags.intersects(TypeFlags::BOOLEAN_LITERAL) {
            return Ok(self.tables.intrinsics.boolean);
        }
        if flags.intersects(TypeFlags::UNION) {
            let TypeData::Union { types, .. } = self.tables.type_of(ty).data else {
                unreachable!("union flag implies union data");
            };
            let types = self.tables.list_copy(types);
            let mut mapped = Vec::with_capacity(types.len());
            let mut changed = false;
            for &t in types.iter() {
                let base = self.get_base_type_of_literal_type(t)?;
                changed |= base != t;
                mapped.push(base);
            }
            if !changed {
                return Ok(ty);
            }
            return self.get_union_type_ex(&mapped, UnionReduction::Literal);
        }
        Ok(ty)
    }

    /// tsc-port: getBaseTypeOfEnumLikeType @6.0.3
    /// tsc-hash: 858147aecede12f638a65d11df4e363261107bd21691b950f2d9b966c18bbe9d
    /// tsc-span: _tsc.js:57436-57438
    pub(crate) fn get_base_type_of_enum_like_type(&mut self, ty: TypeId) -> CheckResult<TypeId> {
        if self.tables.flags_of(ty).intersects(TypeFlags::ENUM_LIKE) {
            if let Some(symbol) = self.tables.type_of(ty).symbol {
                if self
                    .binder
                    .symbol(symbol)
                    .flags
                    .intersects(tsc_types::SymbolFlags::ENUM_MEMBER)
                {
                    let parent = self
                        .get_parent_of_symbol(symbol)
                        .expect("enum member symbols have enum parents");
                    // getDeclaredTypeOfSymbol reduces to the enum arm:
                    // an enum member's parent is always an enum.
                    return self.get_declared_type_of_enum(parent);
                }
            }
        }
        Ok(ty)
    }
}

/// A lazily computed identity: pushing a relation must not resolve mapped modifiers early.
#[derive(Clone, Debug)]
pub(crate) struct RelationStackEntry {
    ty: TypeId,
    identity: std::cell::Cell<StackIdentity>,
}

impl RelationStackEntry {
    fn new(ty: TypeId) -> Self {
        Self {
            ty,
            identity: std::cell::Cell::new(StackIdentity::UNSET),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum RecursionTarget {
    Identity(RecursionIdentity),
    Intersection(TypeId),
}

/// A stack comparison reads one word. The upper half identifies the ID
/// space and the lower half retains every ID bit, including symbol ownership.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StackIdentity(u64);

impl StackIdentity {
    const UNSET: Self = Self(0);
    const INTERSECTION: u64 = 5;

    fn intersection(self) -> Option<TypeId> {
        (self.0 >> 32 == Self::INTERSECTION).then(|| TypeId::new(self.0 as u32))
    }
}

impl RecursionTarget {
    fn packed(self) -> StackIdentity {
        let (tag, id) = match self {
            Self::Identity(RecursionIdentity::Symbol(id)) => (1, id.index()),
            Self::Identity(RecursionIdentity::Node(id)) => (2, id.index()),
            Self::Identity(RecursionIdentity::Type(id)) => (3, id.index()),
            Self::Identity(RecursionIdentity::ConditionalRoot(id)) => (4, id.index()),
            Self::Intersection(id) => (StackIdentity::INTERSECTION, id.index()),
        };
        StackIdentity((tag << 32) | u64::from(id))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum RecursionIdentity {
    Symbol(tsc_binder::SymbolId),
    Type(TypeId),
    /// Every mapper-carrying instance of one conditional root shares
    /// the recursion identity used by inferTypes' expansion guard.
    ConditionalRoot(ConditionalRootId),
    /// Deferred references key on their node (67509-67511): every
    /// mapper-carrying instance over the same annotation shares one
    /// identity, distinct nodes over the same interface do not.
    Node(NodeId),
}

#[cfg(test)]
#[path = "../tests/unit/engine/relation_error_state_tests.rs"]
mod relation_error_state_tests;

#[cfg(test)]
#[path = "../tests/unit/engine/identity_probe_tests.rs"]
mod identity_probe_tests;

#[cfg(test)]
#[path = "../tests/unit/engine/simple_relation_tests.rs"]
mod simple_relation_tests;
