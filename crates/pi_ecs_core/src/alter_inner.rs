//! 即时结构修改配对芯。
#[cfg(test)]
mod tests {
    use crate::{
        access::{AccessTree, StructuralAccess},
        alter::{AlterState, QueryAlterState},
        change_detection::ChangeWindow,
        component::{Component, PlainAccess, StoragePolicy},
        query::{FetchStateResult, NoFilter, QueryFilter, QueryFilterDeclaration, QueryState},
        query_data::Has,
        world::World,
    };
    use pi_ecs_types::{
        entity::{AllocationDomain, ArchetypeId, Entity, EntityLocation},
        error::EcsError,
    };

    struct Tag;
    impl Component for Tag {
        type Access = PlainAccess;
    }

    struct ExternalAll;
    static FILTER_PREPARES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    // SAFETY: no component is read; every published row matches.
    unsafe impl QueryFilter for ExternalAll {
        const IS_ARCHETYPAL: bool = true;
        type State = <NoFilter as QueryFilter>::State;
        type FetchState = <NoFilter as QueryFilter>::FetchState;
        type Fetch<'w> = <NoFilter as QueryFilter>::Fetch<'w>;

        fn init_state(world: &World) -> Result<Self::State, EcsError> {
            NoFilter::init_state(world)
        }

        fn declare_access(state: &Self::State) -> Result<QueryFilterDeclaration, EcsError> {
            NoFilter::declare_access(state)
        }

        fn init_fetch_state(
            _state: &Self::State,
            _scope: crate::query_fetch::FetchScope,
            _binding: &crate::query_fetch::FetchBinding<'_>,
        ) -> Result<FetchStateResult<Self::FetchState>, EcsError> {
            Ok(FetchStateResult::Ready(()))
        }

        unsafe fn prepare<'w>(
            access: &crate::query_fetch::FetchAccess<'w>,
            scope: crate::query_fetch::FetchScope,
            state: &Self::State,
            plan: &Self::FetchState,
        ) -> Result<Self::Fetch<'w>, EcsError> {
            FILTER_PREPARES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            unsafe { NoFilter::prepare(access, scope, state, plan) }
        }
    }

    fn publish_empty(world: &mut World) -> Entity {
        let storage = world.storage.as_mut().unwrap();
        let id = ArchetypeId {
            table: pi_ecs_types::entity::TableId(0),
            variant: pi_ecs_types::entity::VariantId(0),
        };
        let row = storage
            .table_mut(pi_ecs_types::entity::TableId(0))
            .unwrap()
            .claim_row()
            .unwrap();
        let location = EntityLocation::from_parts(
            0,
            storage.member_len(id).unwrap(),
            row.index(),
            pi_ecs_types::entity::TableId(0),
            pi_ecs_types::entity::VariantId(0),
        );
        let entity = world
            .entities
            .allocate(AllocationDomain(0), location)
            .unwrap();
        storage.append_member(id, entity, row).unwrap();
        storage
            .table_mut(pi_ecs_types::entity::TableId(0))
            .unwrap()
            .publish_row(row, entity)
            .unwrap();
        entity
    }

    #[test]
    fn rc_query_alter_reuses_leaf_and_skips_retired_rows() {
        let mut world = World::new().unwrap();
        let tag = world
            .register_component::<Tag>(StoragePolicy::IndependentOnly)
            .unwrap();
        world.finish_registration().unwrap();
        let first = publish_empty(&mut world);
        let retired = publish_empty(&mut world);
        let last = publish_empty(&mut world);
        // SAFETY: the fixture gave this test one strong responsibility per published key.
        assert!(unsafe { world.entity_scope(|scope| scope.delete(retired)) }.unwrap());
        world.flush_destruction().unwrap();
        let pending = publish_empty(&mut world);
        // SAFETY: the fixture transferred one strong responsibility for pending.
        assert!(unsafe { world.entity_scope(|scope| scope.delete(pending)) }.unwrap());
        let query = QueryState::<Has<Tag>, ExternalAll>::new(&mut world).unwrap();
        let mut declaration = query.declaration().unwrap().to_access().unwrap();
        let wrong = AccessTree::Leaf(query.declaration().unwrap().to_access().unwrap());
        declaration.structure = StructuralAccess::Alter {
            added: Box::new([tag]),
            removed: Box::new([]),
        };
        let tree = AccessTree::Leaf(declaration);
        let mut state = QueryAlterState {
            query,
            alteration: AlterState::new(&world, &[tag], &[]).unwrap(),
            added_order: Box::new([tag]),
            sources: Box::new([]),
        };
        let window = ChangeWindow {
            last_run: None,
            this_run: world.read_change_tick(),
        };
        world
            .schedule_scope(|world| {
                let version = crate::unsafe_world_cell::UnsafeWorldCell::from_ref(world)
                    .archetype_revision()
                    .0;
                // SAFETY: no sibling access, and every Item is consumed within this run.
                unsafe {
                    world.system_scope(&wrong, version, |access| {
                        assert!(access.refresh_alter(&mut state).is_err());
                    })?;
                    world.system_scope(&tree, version, |access| -> Result<(), EcsError> {
                        let access = access.refresh_alter(&mut state)?;
                        let first_plan_components =
                            state.alteration.cache.plans[0].additions.as_ptr();
                        let access = access.refresh_alter(&mut state)?;
                        assert_eq!(
                            state.alteration.cache.plans[0].additions.as_ptr(),
                            first_plan_components
                        );
                        let mut query = access
                            .bind_alter::<_, _, crate::bundle::ComponentValue<Tag>, ()>(
                                &mut state, window,
                            )?;
                        assert!(!query.get_mut(last)?);
                        assert!(query.get_mut(retired).is_err());
                        assert!(query.get_mut(pending).is_err());
                        let before = FILTER_PREPARES.load(std::sync::atomic::Ordering::Relaxed);
                        let mut cursor = query.iter_mut();
                        assert_eq!(cursor.fetch_next(), Some(false));
                        cursor.alter(crate::bundle::ComponentValue(Tag))?;
                        // alter() may independently recheck dynamic filtering; only
                        // measure the binding work done by fetch_next().
                        let after_alter =
                            FILTER_PREPARES.load(std::sync::atomic::Ordering::Relaxed);
                        assert_eq!(after_alter - before, 2);
                        assert_eq!(cursor.fetch_next(), Some(false));
                        assert_eq!(cursor.fetch_next(), None);
                        assert_eq!(
                            FILTER_PREPARES.load(std::sync::atomic::Ordering::Relaxed),
                            after_alter
                        );
                        assert!(cursor.alter(crate::bundle::ComponentValue(Tag)).is_err());
                        drop(cursor);
                        assert!(
                            query
                                .alter(first, crate::bundle::ComponentValue(Tag))
                                .is_err()
                        );
                        Ok(())
                    })??;
                }
                Ok(())
            })
            .unwrap();
        state.query.unregister_tracking(&mut world).unwrap();
        for entity in [first, last] {
            assert!(unsafe { world.entity_scope(|scope| scope.delete(entity)) }.unwrap());
        }
        world.flush_destruction().unwrap();
    }
}
use super::{Alter, AlterIter, AlterState, QueryAlter};
use crate::{
    bundle::{Bundle, SystemBundle},
    component::ComponentId,
    world::{World, WorldRef},
};
use pi_ecs_types::{entity::Entity, error::EcsError};
fn empty_cache(
    identity: crate::world::WorldBinding,
    epoch: u64,
    registry: &crate::registry::TypeRegistry,
    added: &[ComponentId],
) -> super::AlterCache {
    super::AlterCache {
        tables: registry
            .tables
            .iter()
            .filter(|layout| added.iter().all(|id| !layout.columns().contains(id)))
            .map(|layout| crate::archetype_scan::TableScan {
                table: layout.id(),
                scanned_variants: 0,
            })
            .collect(),
        world_binding: identity,
        layout_epoch: epoch,
        map: crate::plan_map::ArchetypePlanMap::new(registry.tables.len()),
        plans: Vec::new(),
    }
}

fn fill_cache(
    cache: &mut super::AlterCache,
    registry: &crate::registry::TypeRegistry,
    storage: &pi_ecs_storage::storage::WorldStorage,
    added: &[ComponentId],
    removed: &[ComponentId],
) -> Result<(), EcsError> {
    if added.is_empty() && removed.is_empty() {
        return Ok(());
    }
    use pi_ecs_types::{
        entity::ArchetypeId,
        error::{ErrorKind, classified_error},
    };
    let ends: Vec<_> = cache
        .tables
        .iter()
        .map(|scan| storage.variant_count(scan.table))
        .collect();
    if cache
        .tables
        .iter()
        .zip(&ends)
        .all(|(scan, &end)| scan.scanned_variants == end)
    {
        return Ok(());
    }
    // 只暂存新的转换计划与索引修改；任何准备错误都保留原缓存及其扫描进度。
    let mut map = crate::plan_map::ArchetypePlanMap {
        entries: cache.map.entries.clone(),
        table_count: cache.map.table_count,
    };
    let mut plans = Vec::new();
    for (scan, &end) in cache.tables.iter().zip(&ends) {
        for source in (scan.scanned_variants..end).map(|variant| {
            storage
                .archetype(ArchetypeId {
                    table: scan.table,
                    variant: pi_ecs_types::entity::VariantId(variant as u16),
                })
                .expect("原型缺失")
        }) {
            let has = |id: &ComponentId| source.layout().contains(*id);
            let plan_id = if added.iter().any(has) || !removed.iter().all(has) {
                None
            } else {
                let plan = crate::structural_change::prepare_alter(
                    registry, storage, source, added, removed,
                )?;
                let index = u16::try_from(cache.plans.len() + plans.len())
                    .ok()
                    .filter(|index| *index != u16::MAX)
                    .ok_or_else(|| {
                        classified_error(ErrorKind::ResourceExhausted, "Alter 计划超限")
                    })?;
                plans.push(plan);
                Some(index)
            };
            map.set(scan.table, source.id().variant, plan_id)?;
        }
    }
    cache.plans.extend(plans);
    cache.map = map;
    for (scan, end) in cache.tables.iter_mut().zip(ends) {
        scan.scanned_variants = end;
    }
    Ok(())
}

impl<Q: crate::query::QueryData, F: crate::query::QueryFilter> super::QueryAlterState<Q, F> {
    pub(super) fn declaration_inner(
        &self,
    ) -> Result<
        (
            crate::query::QueryAccessDeclaration,
            crate::access::AccessDeclaration,
        ),
        EcsError,
    > {
        let query = self.query.declaration()?;
        let mut access = query.to_access()?;
        access.structure = crate::access::StructuralAccess::Alter {
            added: self.alteration.added.clone(),
            removed: self.alteration.removed.clone(),
        };
        Ok((query, access))
    }

    pub(crate) fn refresh_alter_cache(
        &mut self,
        registry: &crate::registry::TypeRegistry,
        storage: Option<&pi_ecs_storage::storage::WorldStorage>,
        identity: crate::world::WorldBinding,
        epoch: u64,
    ) -> Result<(), EcsError> {
        use crate::query::QueryTable;
        let alteration = &mut self.alteration;
        let storage = storage.ok_or_else(|| {
            pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "冻结 Alter 存储缺失",
            )
        })?;
        self.query
            .refresh_cache(registry, Some(storage), identity)?;
        alteration.refresh_transition_cache(registry, storage, identity, epoch)?;
        let mut order = Vec::new();
        for (offset, table) in self.query.cache.tables.iter().enumerate() {
            let table_id = usize::from(self.query.cache.first_table) + offset;
            match table {
                QueryTable::Excluded => {}
                QueryTable::Uniform { .. } => order.extend(
                    (0..storage.variant_count(pi_ecs_types::entity::TableId(table_id as u16))).map(
                        |variant| pi_ecs_types::entity::ArchetypeId {
                            table: pi_ecs_types::entity::TableId(table_id as u16),
                            variant: pi_ecs_types::entity::VariantId(variant as u16),
                        },
                    ),
                ),
                QueryTable::Variants { entries, .. } => {
                    order.extend(entries.iter().map(|(variant, _)| {
                        pi_ecs_types::entity::ArchetypeId {
                            table: pi_ecs_types::entity::TableId(table_id as u16),
                            variant: *variant,
                        }
                    }))
                }
            }
        }
        let no_change = alteration.added.is_empty() && alteration.removed.is_empty();
        if !no_change {
            order.retain(|id| alteration.cache.map.get(id.table, id.variant).is_some());
        }
        self.sources = order.into_boxed_slice();
        Ok(())
    }
}

impl AlterState {
    pub(super) fn new_inner(
        _world: &World,
        _added: &[ComponentId],
        _removed: &[ComponentId],
    ) -> Result<AlterState, EcsError> {
        use pi_ecs_types::error::{ErrorKind, classified_error};
        if !_world.registry.frozen {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "Alter 要求冻结登记",
            ));
        }
        let mut added = _added.to_vec();
        let mut removed = _removed.to_vec();
        added.sort_unstable();
        removed.sort_unstable();
        if added.windows(2).any(|pair| pair[0] == pair[1])
            || removed.windows(2).any(|pair| pair[0] == pair[1])
            || added.iter().any(|id| removed.binary_search(id).is_ok())
            || added
                .iter()
                .chain(&removed)
                .any(|id| _world.registry.component(*id).is_none())
        {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "Alter 增删重复、相交或未登记",
            ));
        }
        let cache = empty_cache(
            _world.binding,
            _world.layout_epoch,
            &_world.registry,
            &added,
        );
        Ok(Self {
            added: added.into(),
            removed: removed.into(),
            cache,
        })
    }
}
impl AlterState {
    pub(super) fn prepare_inner(&mut self, _world: WorldRef<'_>) -> Result<(), EcsError> {
        use pi_ecs_types::error::{ErrorKind, classified_error};
        if _world.binding != self.cache.world_binding || !_world.registry.frozen {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "Alter 与冻结 World 不同源",
            ));
        }
        self.refresh_transition_cache(
            &_world.registry,
            _world.storage.as_ref().expect("冻结存储缺失"),
            _world.binding,
            _world.layout_epoch,
        )?;
        Ok(())
    }

    fn refresh_transition_cache(
        &mut self,
        registry: &crate::registry::TypeRegistry,
        storage: &pi_ecs_storage::storage::WorldStorage,
        identity: crate::world::WorldBinding,
        epoch: u64,
    ) -> Result<(), EcsError> {
        if epoch == self.cache.layout_epoch {
            return fill_cache(
                &mut self.cache,
                registry,
                storage,
                &self.added,
                &self.removed,
            );
        }
        let mut next = empty_cache(identity, epoch, registry, &self.added);
        fill_cache(&mut next, registry, storage, &self.added, &self.removed)?;
        self.cache = next;
        Ok(())
    }
    pub(super) unsafe fn bind_in_scope_inner<'a>(
        &'a mut self,
        cell: crate::unsafe_world_cell::UnsafeWorldCell<'a>,
    ) -> Result<Alter<'a>, EcsError> {
        use pi_ecs_types::error::{ErrorKind, classified_error};
        if cell.world_binding() != self.cache.world_binding {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "Alter 与 World 不同源",
            ));
        }
        let root = cell.pointer.as_ptr();
        unsafe {
            let storage = (*root)
                .storage
                .as_ref()
                .ok_or_else(|| classified_error(ErrorKind::InvalidState, "Alter 要求冻结存储"))?;
            self.refresh_transition_cache(
                &(*root).registry,
                storage,
                cell.world_binding(),
                (*root).layout_epoch,
            )?;
            let tick = crate::world::World::advance_scope_tick(cell);
            Ok(Alter {
                state: self,
                world: cell,
                tick,
            })
        }
    }
}
fn apply_fixed_alter<I: Bundle>(
    cell: crate::unsafe_world_cell::UnsafeWorldCell<'_>,
    state: &AlterState,
    tick: crate::change_detection::ChangeTick,
    entity: Entity,
    values: I,
    declared_order: Option<&[ComponentId]>,
) -> Result<(), EcsError> {
    use crate::{
        bundle::{BundleContext, BundleWriter},
        world::AccessMode,
    };
    use pi_ecs_types::error::{ErrorKind, classified_error};
    let root = cell.pointer.as_ptr();
    // SAFETY: each caller supplies the exclusive short structural borrow for the
    // original World. Only detached identity and registry projections are read.
    unsafe {
        let access = &*std::ptr::addr_of!((*root).access);
        let mode = access.mode.get();
        let active = matches!(mode, AccessMode::Maintaining | AccessMode::Running);
        if !active || state.cache.world_binding != cell.world_binding() {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "Alter 缺少同源结构授权",
            ));
        }
        let entities = &*std::ptr::addr_of!((*root).entities);
        if !entities
            .counts(entity)
            .is_some_and(|(strong, _)| strong > 0)
        {
            return Err(classified_error(ErrorKind::NotFound, "Alter 要求存活实体"));
        }
        let registry = &*std::ptr::addr_of!((*root).registry);
        let ids =
            I::component_types()
                .into_iter()
                .map(|ty| {
                    registry.component_ids.get(&ty).copied().ok_or_else(|| {
                        classified_error(ErrorKind::NotFound, "Alter 新增类型未登记")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
        if declared_order.is_some_and(|order| ids != order) {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "Bundle 与登记的 Add 有序组件声明不一致",
            ));
        }
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        if sorted.as_slice() != state.added.as_ref() {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "Bundle 未精确覆盖固定新增组件",
            ));
        }
        let context = BundleContext {
            entities,
            pending: &*std::ptr::addr_of!((*root).pending_destruction),
            access,
        };
        values.validate(&context)?;
        if ids.is_empty() && state.removed.is_empty() {
            let mut written = 0;
            values.write(&mut BundleWriter {
                world: cell,
                context,
                components: &[],
                types: &[],
                layouts: &[],
                targets: &[],
                written: &mut written,
            });
            let mode = access.mode.get();
            assert!(
                matches!(mode, AccessMode::Maintaining | AccessMode::Running) && written == 0,
                "新增 Bundle 未按声明完整写入"
            );
            return Ok(());
        }
        let authorized = declared_order.unwrap_or(&ids);
        let location = entities
            .locate(entity)
            .ok_or_else(|| crate::query::missing_entity(entity))?;
        let source = location.archetype();
        let plan = state
            .cache
            .map
            .get(source.table, source.variant)
            .and_then(|index| state.cache.plans.get(usize::from(index)))
            .ok_or_else(|| crate::query::unmatched_entity(entity))?;
        crate::structural_change::execute_alter(
            cell,
            entity,
            authorized,
            values,
            &state.removed,
            tick,
            false,
            Some(plan),
        )
    }
}

impl Alter<'_> {
    pub(super) fn alter_inner<I: Bundle>(
        &mut self,
        _entity: Entity,
        _values: I,
    ) -> Result<(), EcsError> {
        { apply_fixed_alter(self.world, self.state, self.tick, _entity, _values, None) }
    }
}
impl<'run, Q, F, Add, Remove> QueryAlter<'run, Q, F, Add, Remove>
where
    Q: crate::query::QueryData,
    F: crate::query::QueryFilter,
    Add: SystemBundle<Shape = Add> + 'static,
    Remove: Bundle,
{
    fn require_live_source(&self, entity: Entity) -> Result<(), EcsError> {
        let root = self.access.world.pointer.as_ptr();
        // SAFETY: this leaf permits identity lookup, and the source snapshot is fixed for its lease.
        let entities = unsafe { &*std::ptr::addr_of!((*root).entities) };
        let location = entities
            .locate(entity)
            .ok_or_else(|| crate::query::missing_entity(entity))?;
        if !entities
            .counts(entity)
            .is_some_and(|(strong, _)| strong > 0)
            || self
                .state
                .sources
                .binary_search_by_key(
                    &(location.archetype().table.0, location.archetype().variant.0),
                    |id| (id.table.0, id.variant.0),
                )
                .is_err()
        {
            return Err(crate::query::unmatched_entity(entity));
        }
        Ok(())
    }

    pub(super) fn query_get_inner(&mut self, _entity: Entity) -> Result<Q::Item<'_, '_>, EcsError> {
        {
            self.require_live_source(_entity)?;
            let mut fetch = self.access.fetch_access()?;
            fetch.world = self.access.world.reborrow();
            fetch.window = Some(self.window);
            fetch.write_tick = Some(self.window.this_run);
            // SAFETY: the short exclusive borrow excludes every other operation on this leaf.
            unsafe { crate::query::QueryState::fetch_one(&self.state.query, &fetch, _entity) }
        }
    }
    pub(super) fn iter_inner(&mut self) -> AlterIter<'_, 'run, Q, F, Add, Remove> {
        AlterIter {
            source: self,
            current: None,
            archetype_cursor: 0,
            member_cursor: 0,
            fetch: None,
        }
    }
    pub(super) fn query_alter_inner<I: SystemBundle<Shape = Add>>(
        &mut self,
        _entity: Entity,
        _values: I,
    ) -> Result<(), EcsError> {
        {
            {
                self.require_live_source(_entity)?;
                let mut access = self.access.fetch_access()?;
                access.world = self.access.world.reborrow();
                access.window = Some(self.window);
                access.write_tick = Some(self.window.this_run);
                // SAFETY: the exclusive short borrow protects the original leaf;
                // the temporary fetch is dropped before any structure mutation.
                unsafe {
                    crate::query::QueryState::prepare_cached_target(
                        &self.state.query,
                        &access,
                        _entity,
                    )?
                };
            }
            apply_fixed_alter(
                self.access.world,
                &self.state.alteration,
                self.window.this_run,
                _entity,
                _values,
                Some(&self.state.added_order),
            )
        }
    }
}
impl<'run, Q, F, Add, Remove> AlterIter<'_, 'run, Q, F, Add, Remove>
where
    Q: crate::query::QueryData,
    F: crate::query::QueryFilter,
    Add: SystemBundle<Shape = Add> + 'static,
    Remove: Bundle,
{
    pub(super) fn iter_next_inner(&mut self) -> Option<Q::Item<'_, '_>> {
        self.current = None;
        {
            use crate::query_fetch::{FetchEntity, FilterFetch, PreparedFetch, QueryFetch};
            let source = &mut *self.source;
            let mut access = source.access.fetch_access().expect("Alter requires a leaf");
            access.window = Some(source.window);
            access.write_tick = Some(source.window.this_run);
            // SAFETY: the iterator owns the short leaf borrow. Only copied member data
            // is retained before fetching a component result.
            let storage = unsafe { &*std::ptr::addr_of!((*access.world.pointer.as_ptr()).storage) }
                .as_ref()
                .expect("Alter requires frozen storage");
            // SAFETY: the same leaf keeps the entity directory alive for this call.
            let identities =
                unsafe { &*std::ptr::addr_of!((*access.world.pointer.as_ptr()).entities) };
            loop {
                let row = u32::try_from(self.member_cursor).expect("Alter row overflow");
                let id = *source.state.sources.get(self.archetype_cursor)?;
                let end = storage.member_len(id).expect("Alter archetype missing");
                let entity = (row < end)
                    .then(|| storage.member(id, row))
                    .flatten()
                    .map(|member| member.entity);
                if row >= end {
                    self.archetype_cursor += 1;
                    self.member_cursor = 0;
                    self.fetch = None;
                    continue;
                }
                self.member_cursor += 1;
                let Some(entity) = entity else { continue };
                let Some(location) = identities.locate(entity) else {
                    continue;
                };
                if location.archetype() != id
                    || location.archetype_row().index() != row
                    || !identities
                        .counts(entity)
                        .is_some_and(|(strong, _)| strong > 0)
                {
                    continue;
                }
                if self.fetch.is_none() {
                    let state = &source.state.query;
                    let (scope, plan) = state
                        .point_plan(id)
                        .expect("Alter source query plan missing");
                    // SAFETY: the source is selected by the original leaf; the bound
                    // fetch retains no member borrow or entity-local value reference.
                    self.fetch = Some(unsafe {
                        PreparedFetch {
                            data: Q::Fetch::prepare(&access, scope, &state.data_state, &plan.data)
                                .expect("Alter data fetch preparation failed"),
                            filter: F::prepare(&access, scope, &state.filter_state, &plan.filter)
                                .expect("Alter filter fetch preparation failed"),
                        }
                    });
                }
                let target = FetchEntity::located(entity, location);
                let fetch = self.fetch.as_mut().expect("Alter source fetch missing");
                // SAFETY: the target is still a live member of the bound source.
                // The result lifetime is the borrow of this call, not the lease of the fetch.
                if unsafe { fetch.filter.matches(&target) } {
                    self.current = Some(entity);
                    return Some(unsafe { fetch.data.fetch_at(&target) });
                }
            }
        }
    }
    pub(super) fn iter_alter_inner<I: SystemBundle<Shape = Add>>(
        &mut self,
        _values: I,
    ) -> Result<(), EcsError> {
        let entity = self.current.ok_or_else(|| {
            pi_ecs_types::error::classified_error(
                pi_ecs_types::error::ErrorKind::InvalidState,
                "Alter 游标无当前项",
            )
        })?;
        self.source.query_alter_inner(entity, _values)
    }
}
