//! 类型化过滤状态与组合分派。
use super::*;
use crate::{
    query_data::{ComponentStorageBinding, ComponentView},
    tracking::ComponentTickDemand,
};
use pi_ecs_types::error::{ErrorKind, classified_error};

pub(crate) trait FilterParts: QueryFilter {
    fn init(world: &World) -> Result<Self::State, EcsError>;
    fn declaration(state: &Self::State) -> Result<QueryFilterDeclaration, EcsError>;
    fn bind(
        state: &Self::State,
        scope: FetchScope,
        binding: &crate::query_fetch::FetchBinding<'_>,
    ) -> Result<crate::query::FetchStateResult<Self::FetchState>, EcsError>;
    unsafe fn run<'a>(
        access: &FetchAccess<'a>,
        scope: FetchScope,
        state: &Self::State,
        plan: &Self::FetchState,
    ) -> Result<Self::Fetch<'a>, EcsError>;
}

#[cfg(test)]
#[test]
fn typed_filter_binding_keeps_independent_membership_variant_specific() {
    use crate::{
        component::{Component, PlainAccess, StoragePolicy},
        query::FetchStateResult::*,
    };
    struct Tagged;
    impl Component for Tagged {
        type Access = PlainAccess;
    }
    let mut world = World::new().unwrap();
    world
        .register_component::<Tagged>(StoragePolicy::IndependentOnly)
        .unwrap();
    world.finish_registration().unwrap();
    let binding = crate::query_fetch::FetchBinding {
        storage: world.storage.as_ref().unwrap(),
    };
    let state = With::<Tagged>::init_state(&world).unwrap();
    assert!(matches!(
        <With<Tagged> as FilterParts>::bind(
            &state,
            FetchScope::Table {
                table: pi_ecs_types::entity::TableId(0)
            },
            &binding
        )
        .unwrap(),
        NeedsVariants
    ));
    assert!(matches!(
        <With<Tagged> as FilterParts>::bind(
            &state,
            FetchScope::new(
                crate::archetype::ArchetypeIter::new(binding.storage)
                    .get(0)
                    .unwrap()
            ),
            &binding
        )
        .unwrap(),
        NotMatched
    ));
    world.close().unwrap();
}

fn no_demands(expression: FilterExpression) -> QueryFilterDeclaration {
    QueryFilterDeclaration {
        expression,
        tracking: Box::new([]),
        tick_reads: Box::new([]),
    }
}

fn resolve<T: 'static>(world: &World) -> Result<ComponentId, EcsError> {
    world
        .registry
        .component_ids
        .get(&std::any::TypeId::of::<T>())
        .copied()
        .ok_or_else(|| classified_error(ErrorKind::NotFound, "过滤组件未登记"))
}

fn leaf_expression(state: &CompositeFilterState) -> FilterExpression {
    use FilterExpression::*;
    match state.expression {
        All => All,
        None => None,
        With(id) => With(id),
        Without(id) => Without(id),
        Added(id) => Added(id),
        Changed(id) => Changed(id),
        And(_) | Or(_) => unreachable!("组合过滤不使用叶子表达式"),
    }
}

fn bind_leaf(
    state: &CompositeFilterState,
    scope: FetchScope,
    binding: &crate::query_fetch::FetchBinding<'_>,
) -> Result<crate::query::FetchStateResult<CompositeFilterState>, EcsError> {
    use crate::{archetype::ComponentStorage, query::FetchStateResult::*};
    use FilterExpression::*;
    let id = match state.expression {
        None => return Ok(NotMatched),
        All => {
            return Ok(Ready(CompositeFilterState {
                expression: All,
                tick_storages: Some(Box::new([])),
            }));
        }
        With(id) | Without(id) | Added(id) | Changed(id) => id,
        And(_) | Or(_) => unreachable!("组合过滤不使用叶子绑定"),
    };
    let (archetype_id, uniform) = match scope {
        FetchScope::Table { table } => (
            pi_ecs_types::entity::ArchetypeId {
                table,
                variant: pi_ecs_types::entity::VariantId(0),
            },
            true,
        ),
        FetchScope::Archetype { archetype } => (archetype, false),
    };
    let archetype = binding
        .storage
        .archetype(archetype_id)
        .ok_or_else(|| classified_error(ErrorKind::NotFound, "过滤范围不存在"))?;
    let source = archetype.layout().storage_of(id);
    if uniform && !matches!(source, Some(ComponentStorage::TableColumn(_))) {
        return Ok(NeedsVariants);
    }
    if source.is_some() == matches!(state.expression, Without(_)) {
        return Ok(NotMatched);
    }
    let mut tick_storages = Vec::new();
    if matches!(state.expression, Added(_) | Changed(_)) {
        let storage = match source.expect("变化过滤只匹配含该组件的原型") {
            ComponentStorage::TableColumn(column) => {
                ComponentStorageBinding::Column(binding.column_address(archetype_id.table, column)?)
            }
            ComponentStorage::LocalColumn(column) => ComponentStorageBinding::ArchetypeColumn(
                binding.archetype_column_address(archetype_id, column)?,
            ),
            ComponentStorage::Independent => {
                ComponentStorageBinding::Independent(binding.independent_address(id)?)
            }
        };
        tick_storages.push(storage);
    }
    Ok(Ready(CompositeFilterState {
        expression: leaf_expression(state),
        tick_storages: Some(tick_storages.into_boxed_slice()),
    }))
}

unsafe fn run_leaf<'a>(
    access: &FetchAccess<'a>,
    state: &CompositeFilterState,
    plan: &CompositeFilterState,
) -> Result<CompositeFilterFetch<'a>, EcsError> {
    let sources = plan
        .tick_storages
        .as_ref()
        .ok_or_else(|| classified_error(ErrorKind::InvalidState, "过滤未绑定"))?;
    let window = access.window;
    if !sources.is_empty() && window.is_none() {
        return Err(classified_error(
            ErrorKind::InvalidState,
            "变化过滤需要观察窗口",
        ));
    }
    if let FilterExpression::Added(id) | FilterExpression::Changed(id) = state.expression {
        if !access.declaration.tick_reads.contains(&id) {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "变化过滤缺少 tick 权限",
            ));
        }
    }
    let ticks = sources
        .iter()
        .map(|source| match source {
            ComponentStorageBinding::Missing => ComponentView::Missing,
            // SAFETY: bound roots belong to the original authorization, which excludes maintenance.
            ComponentStorageBinding::Column(pointer) => {
                ComponentView::Column(unsafe { pointer.as_ref().bind_view() })
            }
            ComponentStorageBinding::ArchetypeColumn(pointer) => {
                ComponentView::ArchetypeColumn(unsafe { pointer.as_ref().bind_view() })
            }
            ComponentStorageBinding::Independent(pointer) => {
                ComponentView::Independent(unsafe { pointer.as_ref().bind_view() })
            }
        })
        .collect();
    Ok(CompositeFilterFetch {
        access: access.retain(),
        ticks,
        expression: leaf_expression(state),
        window,
    })
}

macro_rules! filter_protocol {
    () => {
        fn init_state(world: &World) -> Result<Self::State, EcsError> {
            <Self as FilterParts>::init(world)
        }
        fn declare_access(state: &Self::State) -> Result<QueryFilterDeclaration, EcsError> {
            <Self as FilterParts>::declaration(state)
        }
        fn init_fetch_state(
            state: &Self::State,
            scope: FetchScope,
            binding: &crate::query_fetch::FetchBinding<'_>,
        ) -> Result<crate::query::FetchStateResult<Self::FetchState>, EcsError> {
            <Self as FilterParts>::bind(state, scope, binding)
        }
        unsafe fn prepare<'a>(
            access: &FetchAccess<'a>,
            scope: FetchScope,
            state: &Self::State,
            fetch_state: &Self::FetchState,
        ) -> Result<Self::Fetch<'a>, EcsError> {
            unsafe { <Self as FilterParts>::run(access, scope, state, fetch_state) }
        }
    };
}

use crate::query::{NoFilter, NoFilterFetch};

unsafe impl FilterFetch<'_> for NoFilterFetch {
    unsafe fn matches(&mut self, _: &FetchEntity) -> bool {
        true
    }
}

unsafe impl QueryFilter for NoFilter {
    const IS_ARCHETYPAL: bool = true;
    type State = ();
    type FetchState = ();
    type Fetch<'a> = NoFilterFetch;
    fn init_state(_: &World) -> Result<(), EcsError> {
        Ok(())
    }
    fn declare_access(_: &()) -> Result<QueryFilterDeclaration, EcsError> {
        Ok(no_demands(FilterExpression::All))
    }
    fn init_fetch_state(
        _: &(),
        _: FetchScope,
        _: &crate::query_fetch::FetchBinding<'_>,
    ) -> Result<crate::query::FetchStateResult<()>, EcsError> {
        Ok(crate::query::FetchStateResult::Ready(()))
    }
    unsafe fn prepare<'a>(
        _: &FetchAccess<'a>,
        _: FetchScope,
        _: &(),
        _: &(),
    ) -> Result<NoFilterFetch, EcsError> {
        Ok(NoFilterFetch)
    }
}

macro_rules! filter_leaf {
    ($filter:ty, [$($generic:tt)*], $archetypal:literal, $init:expr) => {
        unsafe impl<$($generic)*> QueryFilter for $filter {
            const IS_ARCHETYPAL: bool = $archetypal;
            type State = CompositeFilterState;
            type FetchState = CompositeFilterState;
            type Fetch<'a> = CompositeFilterFetch<'a>;
            filter_protocol!();
        }
        impl<$($generic)*> FilterParts for $filter {
            fn init(world: &World) -> Result<Self::State, EcsError> {
                Ok(CompositeFilterState { expression: ($init)(world)?, tick_storages: None })
            }
            fn declaration(state: &Self::State) -> Result<QueryFilterDeclaration, EcsError> {
                let mut declaration = no_demands(leaf_expression(state));
                if let FilterExpression::Added(id) | FilterExpression::Changed(id) = state.expression {
                    declaration.tracking = Box::new([ComponentTickDemand { component: id, added: matches!(state.expression, FilterExpression::Added(_)), changed: matches!(state.expression, FilterExpression::Changed(_)) }]);
                    declaration.tick_reads = Box::new([id]);
                }
                Ok(declaration)
            }
            fn bind(state: &Self::State, scope: FetchScope, binding: &crate::query_fetch::FetchBinding<'_>) -> Result<crate::query::FetchStateResult<Self::FetchState>, EcsError> {
                bind_leaf(state, scope, binding)
            }
            unsafe fn run<'a>(access: &FetchAccess<'a>, _: FetchScope, state: &Self::State, plan: &Self::FetchState) -> Result<Self::Fetch<'a>, EcsError> { unsafe { run_leaf(access, state, plan) } }
        }
    };
}
filter_leaf!((), [], true, |_: &World| Ok::<_, EcsError>(
    FilterExpression::All
));
filter_leaf!(Or<()>, [], true, |_: &World| Ok::<_, EcsError>(
    FilterExpression::None
));
filter_leaf!(With<T>, [T: 'static], true, |world: &World| resolve::<T>(world).map(FilterExpression::With));
filter_leaf!(Without<T>, [T: 'static], true, |world: &World| resolve::<T>(world).map(FilterExpression::Without));
filter_leaf!(Added<T>, [T: 'static], false, |world: &World| resolve::<T>(world).map(FilterExpression::Added));
filter_leaf!(Changed<T>, [T: 'static], false, |world: &World| resolve::<T>(world).map(FilterExpression::Changed));

macro_rules! filter_tuple {
    ($($F:ident:$i:tt),+) => {
        filter_tuple!(@impl false, And, ($($F,)+), $($F:$i),+);
        filter_tuple!(@impl true, Or, Or<($($F,)+)>, $($F:$i),+);
        unsafe impl<'a, $($F: FilterFetch<'a>,)+ const ANY: bool> FilterFetch<'a> for FilterTupleFetch<($(Option<$F>,)+), ANY> {
            unsafe fn matches(&mut self, entity: &FetchEntity) -> bool {
                let mut result = !ANY;
                $(if result != ANY {
                    let matched = self.children.$i.as_mut().is_some_and(|child| unsafe { child.matches(entity) });
                    result = matched;
                })+
                result
            }
        }
    };
    (@impl $any:literal, $expr:ident, $ty:ty, $($F:ident:$i:tt),+) => {
        unsafe impl<$($F: QueryFilter),+> QueryFilter for $ty {
            const IS_ARCHETYPAL: bool = true $(&& $F::IS_ARCHETYPAL)+;
            type State = FilterTupleState<($($F::State,)+)>;
            type FetchState = FilterTupleFetchState<($(Option<$F::FetchState>,)+)>;
            type Fetch<'a> = FilterTupleFetch<($(Option<$F::Fetch<'a>>,)+), $any>;
            filter_protocol!();
        }
        impl<$($F: QueryFilter),+> FilterParts for $ty {
            fn init(world: &World) -> Result<Self::State, EcsError> {
                Ok(FilterTupleState { children: ($($F::init_state(world)?,)+) })
            }
            fn declaration(state: &Self::State) -> Result<QueryFilterDeclaration, EcsError> {
                let mut expressions = Vec::new();
                let mut ticks = Vec::new();
                let mut reads = Vec::new();
                $(let child = $F::declare_access(&state.children.$i)?;
                  expressions.push(child.expression);
                  ticks.extend(child.tracking);
                  reads.extend(child.tick_reads);)+
                Ok(QueryFilterDeclaration { expression: FilterExpression::$expr(expressions), tracking: ticks.into(), tick_reads: reads.into() })
            }
            fn bind(state: &Self::State, scope: FetchScope, binding: &crate::query_fetch::FetchBinding<'_>) -> Result<crate::query::FetchStateResult<Self::FetchState>, EcsError> {
                use crate::query::FetchStateResult::*;
                let mut variants = false;
                let mut hits = 0usize;
                let mut count = 0usize;
                let children = ($( {
                    count += 1;
                    match $F::init_fetch_state(&state.children.$i, scope, binding)? {
                        Ready(child) => { hits += 1; Some(child) }
                        NotMatched => None,
                        NeedsVariants => { variants = true; None },
                    }
                }, )+);
                if variants {
                    return match scope {
                        FetchScope::Table { .. } => Ok(NeedsVariants),
                        FetchScope::Archetype { .. } => Err(classified_error(ErrorKind::InvalidState, "具体原型不能请求过滤变体")),
                    };
                }
                if if $any { hits == 0 } else { hits != count } {
                    return Ok(NotMatched);
                }
                Ok(Ready(FilterTupleFetchState { children }))
            }
            unsafe fn run<'a>(access: &FetchAccess<'a>, scope: FetchScope, state: &Self::State, plan: &Self::FetchState) -> Result<Self::Fetch<'a>, EcsError> {
                let children = ($(plan.children.$i.as_ref().map(|child| unsafe { $F::prepare(access, scope, &state.children.$i, child) }).transpose()?,)+);
                Ok(FilterTupleFetch { children })
            }
        }
    };
}
filter_tuple!(F0:0);
filter_tuple!(F0:0, F1:1);
filter_tuple!(F0:0, F1:1, F2:2);
filter_tuple!(F0:0, F1:1, F2:2, F3:3);
filter_tuple!(F0:0, F1:1, F2:2, F3:3, F4:4);
filter_tuple!(F0:0, F1:1, F2:2, F3:3, F4:4, F5:5);
filter_tuple!(F0:0, F1:1, F2:2, F3:3, F4:4, F5:5, F6:6);
filter_tuple!(F0:0, F1:1, F2:2, F3:3, F4:4, F5:5, F6:6, F7:7);

impl CompositeFilterFetch<'_> {
    pub(crate) fn matches_inner(
        _fetch: &mut CompositeFilterFetch<'_>,
        _entity: &FetchEntity,
    ) -> bool {
        let added = match _fetch.expression {
            FilterExpression::Added(_) => true,
            FilterExpression::Changed(_) => false,
            FilterExpression::None => return false,
            _ => return true,
        };
        let ticks = match &_fetch.ticks[0] {
            ComponentView::Missing => return false,
            ComponentView::Column(view) => unsafe { view.ticks(_entity.table_row() as usize) },
            ComponentView::ArchetypeColumn(view) => unsafe {
                view.ticks(_entity.archetype_row() as usize)
            },
            ComponentView::Independent(view) => {
                unsafe { view.ticks(_entity.entity) }.expect("已匹配的独立存储 tick 缺失")
            }
        };
        let window = _fetch.window.expect("变化过滤未绑定窗口");
        let tick =
            if added { ticks.added } else { ticks.changed }.expect("变化过滤所需 tick 未启用");
        window.contains(Some(tick))
    }
}
