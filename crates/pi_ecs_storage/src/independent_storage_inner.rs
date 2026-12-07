#[cfg(test)]
#[test]
fn prepared_independent_slot_is_invisible_until_in_place_publication() {
    use pi_ecs_types::entity::KeyData;
    use std::{alloc::Layout, mem::MaybeUninit};
    let mut storage = IndependentStorage::new(ComponentId(0), Layout::new::<u64>()).unwrap();
    let entity = Entity::from(KeyData::new(1, 1));
    storage.prepare_tracked(entity).unwrap();
    let mut target = storage
        .prepared_value_slot(entity)
        .unwrap()
        .cast::<MaybeUninit<u64>>();
    assert!(storage.get(entity).is_none());
    // SAFETY: this is the unique writer of the prepared u64 slot.
    unsafe {
        target.as_mut().write(317);
        storage.publish_prepared_value(
            entity,
            pi_ecs_types::change_detection::ComponentTicks {
                added: None,
                changed: None,
            },
        );
    }
    assert!(storage.prepared_value_slot(entity).is_none());
    let value = storage.remove(entity).unwrap();
    // SAFETY: the removed slot contains the u64 installed above, with one owner.
    assert_eq!(unsafe { value.read::<u64>() }, 317);
}
use super::*;
use crate::raw_arr::RawArrError;
use pi_ecs_types::{
    entity::{Key, KeyData, LOCAL_SLOT_BITS, LOCAL_SLOT_MASK},
    error::{ErrorKind, Report, classified_error},
};
use std::sync::atomic::{AtomicU32, Ordering};

const DOMAIN_SLOTS: usize = LOCAL_SLOT_MASK as usize + 1;
type Tick = Option<ChangeTick>;

fn raw_error(cause: RawArrError) -> EcsError {
    Report::new(ErrorKind::ResourceExhausted).attach_opaque(cause)
}

fn addresses(index: u32) -> (usize, usize) {
    (
        (index >> LOCAL_SLOT_BITS) as usize,
        (index & LOCAL_SLOT_MASK) as usize,
    )
}

impl<A> IndependentDomains<A> {
    fn with_domains(domains: usize) -> Self {
        Self(DomainArrays::with_domains(domains, OnceLock::new))
    }

    fn domain(&self, domain: usize) -> Option<&A> {
        self.0.domain(domain)?.get().map(Box::as_ref)
    }

    fn domain_mut(&mut self, domain: usize) -> Option<&mut A> {
        self.0.domain_mut(domain)?.get_mut().map(Box::as_mut)
    }

    fn ensure_domain(
        &mut self,
        domain: usize,
        create: impl FnOnce() -> A,
    ) -> Result<&mut A, EcsError> {
        let cell = self.0.ensure_domain(domain, OnceLock::new)?;
        cell.get_or_init(|| Box::new(create()));
        Ok(cell.get_mut().expect("initialized domain").as_mut())
    }

    fn prepare_domain(&self, domain: usize, create: impl FnOnce() -> A) -> Result<&A, EcsError> {
        let cell = self.0.domain(domain).ok_or_else(|| {
            classified_error(
                ErrorKind::InvalidInput,
                "independent birth domain outside fixed directory",
            )
        })?;
        Ok(cell.get_or_init(|| Box::new(create())).as_ref())
    }
}

impl IndependentDomains<SegmentedRawArr> {
    fn empty_values(layout: Layout) -> SegmentedRawArr {
        unsafe fn init(pointer: *mut u8) {
            unsafe { pointer.cast::<AtomicU32>().write(AtomicU32::new(0)) };
        }
        // Each slot starts with a u32 generation; ECS owns the component bytes.
        unsafe { SegmentedRawArr::new(layout, init, None) }
    }

    #[inline]
    fn get(&self, index: u32) -> Option<*mut u8> {
        let (domain, slot) = addresses(index);
        self.domain(domain)?.get(slot)
    }

    fn alloc(&mut self, index: u32) -> Result<*mut u8, EcsError> {
        let (domain, slot) = addresses(index);
        let layout = self
            .domain(0)
            .expect("inline domain initialized")
            .element_layout();
        self.ensure_domain(domain, || Self::empty_values(layout))?
            .alloc(slot)
            .map_err(raw_error)
    }

    fn slots_from(&self, start: u32) -> impl Iterator<Item = (u32, *mut u8)> + '_ {
        let (start_domain, start_slot) = addresses(start);
        self.0
            .iter()
            .enumerate()
            .skip(start_domain)
            .filter_map(|(index, cell)| Some((index, cell.get()?)))
            .flat_map(move |(domain, array)| {
                let first_slot = if domain == start_domain {
                    start_slot
                } else {
                    0
                };
                let base = domain << LOCAL_SLOT_BITS;
                array
                    .slice(first_slot..DOMAIN_SLOTS)
                    .map(move |(slot, pointer)| ((base | slot) as u32, pointer))
            })
    }
}

impl TickArrays {
    fn alloc_tick(&mut self, index: u32) -> Result<&mut Tick, EcsError> {
        let (domain, slot) = addresses(index);
        Ok(self.ensure_domain(domain, Arr::new)?.alloc(slot))
    }

    fn tick(&self, index: u32) -> &Tick {
        let (domain, slot) = addresses(index);
        self.domain(domain)
            .and_then(|array| array.get(slot))
            .expect("missing independent tick slot")
    }

    fn tick_mut(&mut self, index: u32) -> &mut Tick {
        let (domain, slot) = addresses(index);
        let array = self
            .domain_mut(domain)
            .expect("missing independent tick domain");
        array.get_mut(slot).expect("missing independent tick slot")
    }

    /// The selected tick must be exclusively accessible while the result is live.
    unsafe fn load_tick(&self, index: u32) -> &mut Tick {
        let (domain, slot) = addresses(index);
        let array = self
            .domain(domain)
            .expect("missing independent tick domain");
        unsafe { array.load(slot) }.expect("missing independent tick slot")
    }
}

// SAFETY: caller supplies an initialized slot and keeps its backing array alive.
unsafe fn generation<'a>(slot: *mut u8) -> &'a AtomicU32 {
    unsafe { &*slot.cast::<AtomicU32>() }
}

fn valid_key(key: KeyData) -> bool {
    key.version() & 1 != 0 && key.as_ffi() != u64::MAX
}

impl IndependentStorage {
    pub fn new(component: ComponentId, value_layout: Layout) -> Result<Self, EcsError> {
        Self::with_domains(component, value_layout, 2)
    }

    /// Reserves stable directory entries for the World's birth domains. Buckets
    /// and descriptors of unused domains are initialized on demand.
    pub fn with_domains(
        component: ComponentId,
        value_layout: Layout,
        domains: usize,
    ) -> Result<Self, EcsError> {
        let (layout, value_offset) = Layout::new::<AtomicU32>()
            .extend(value_layout)
            .map_err(|_| raw_error(RawArrError::LayoutOverflow))?;
        let values = IndependentDomains::with_domains(domains);
        values.prepare_domain(0, || {
            IndependentDomains::empty_values(layout.pad_to_align())
        })?;
        Ok(Self {
            component,
            value_layout,
            value_offset,
            values,
            added: None,
            changed: None,
            shutdown_next: Some(0),
        })
    }

    pub fn component(&self) -> ComponentId {
        self.component
    }

    #[inline]
    fn value_at(&self, slot: *mut u8) -> NonNull<u8> {
        // SAFETY: a slot has the allocation layout computed by IndependentStorage::new.
        unsafe { NonNull::new_unchecked(slot.add(self.value_offset)) }
    }

    #[inline]
    fn live_slot(&self, key: KeyData) -> Option<*mut u8> {
        if !valid_key(key) {
            return None;
        }
        let slot = self.values.get(key.index())?;
        // SAFETY: the first word is initialized for every allocated slot;
        // state writes require exclusive maintenance, excluded by this borrow.
        (unsafe { generation(slot).load(Ordering::Acquire) } == key.version()).then_some(slot)
    }

    pub fn prepare(&mut self, entity: Entity) -> Result<(), EcsError> {
        if self.added.is_some() || self.changed.is_some() {
            return Err(classified_error(
                ErrorKind::InvalidState,
                "use prepare_tracked for tracked storage",
            ));
        }
        self.prepare_tracked(entity)
    }

    /// Ensures backing storage for a vacant slot and its enabled ticks. The
    /// generation remains zero. Prepare and publish in the same maintenance operation.
    pub fn prepare_tracked(&mut self, entity: Entity) -> Result<(), EcsError> {
        let key = entity.data();
        if !valid_key(key) {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "invalid independent entity generation",
            ));
        }
        let slot = self.values.alloc(key.index())?;
        if unsafe { generation(slot) }.load(Ordering::Relaxed) != 0 {
            return Err(classified_error(
                ErrorKind::AlreadyExists,
                "independent slot is already occupied",
            ));
        }
        for ticks in [&mut self.added, &mut self.changed].into_iter().flatten() {
            ticks.alloc_tick(key.index())?;
        }
        Ok(())
    }

    fn vacant_slot(&self, key: KeyData) -> Option<*mut u8> {
        if !valid_key(key) {
            return None;
        }
        let slot = self.values.get(key.index())?;
        (unsafe { generation(slot).load(Ordering::Acquire) } == 0).then_some(slot)
    }

    /// Returns an allocated, unpublished slot. The caller must first prepare
    /// this entity in the current maintenance operation; vacancy proves no identity.
    pub fn prepared_value_slot(&mut self, entity: Entity) -> Option<NonNull<u8>> {
        Some(self.value_at(self.vacant_slot(entity.data())?))
    }

    /// Publishes a value written directly into a prepared slot.
    /// # Safety
    /// The caller must have prepared this entity in the current exclusive maintenance
    /// operation, and the slot must hold one fully initialized, uniquely owned value.
    pub unsafe fn publish_prepared_value(&mut self, entity: Entity, ticks: ComponentTicks) {
        self.commit(entity.data(), None, ticks);
    }

    pub fn insert_tracked(&mut self, entity: Entity, value: OwningPtr<'_>, ticks: ComponentTicks) {
        self.commit(entity.data(), Some(value.as_non_null().as_ptr()), ticks);
    }

    pub fn insert(&mut self, entity: Entity, value: OwningPtr<'_>) {
        self.insert_tracked(
            entity,
            value,
            ComponentTicks {
                added: None,
                changed: None,
            },
        );
    }

    /// Moves the initialized source bytes into a prepared slot without tracking.
    /// # Safety
    /// The source must hold one uniquely owned value of the registered type and
    /// layout, disjoint from the destination. It must not be used or dropped after success.
    pub unsafe fn insert_raw(&mut self, entity: Entity, source: *mut u8, layout: Layout) {
        assert_eq!(layout, self.value_layout);
        self.commit(
            entity.data(),
            Some(source),
            ComponentTicks {
                added: None,
                changed: None,
            },
        );
    }

    fn commit(&mut self, key: KeyData, source: Option<*mut u8>, ticks: ComponentTicks) {
        assert_eq!(
            self.added.is_some(),
            ticks.added.is_some(),
            "Added tick shape mismatch"
        );
        assert_eq!(
            self.changed.is_some(),
            ticks.changed.is_some(),
            "Changed tick shape mismatch"
        );
        let slot = self
            .vacant_slot(key)
            .expect("independent insertion requires an allocated vacant slot and a valid key");
        let target = self.value_at(slot);
        let added = self.added.as_mut().map(|a| a.tick_mut(key.index()));
        let changed = self.changed.as_mut().map(|a| a.tick_mut(key.index()));
        // SAFETY: validation is complete. Source ownership is handed off by the caller;
        // the destination is reserved and exclusive. Publication is the final write.
        unsafe {
            if let Some(source) = source {
                if self.value_layout.size() != 0 {
                    std::ptr::copy_nonoverlapping(
                        source,
                        target.as_ptr(),
                        self.value_layout.size(),
                    );
                }
            }
            if let Some(added) = added {
                *added = ticks.added;
            }
            if let Some(changed) = changed {
                *changed = ticks.changed;
            }
            generation(slot).store(key.version(), Ordering::Release);
        }
    }

    #[inline]
    pub fn get(&self, entity: Entity) -> Option<Ptr<'_>> {
        let pointer = self.value_at(self.live_slot(entity.data())?);
        Some(unsafe { Ptr::new(pointer) })
    }

    pub fn get_mut(&mut self, entity: Entity) -> Option<PtrMut<'_>> {
        let pointer = self.value_at(self.live_slot(entity.data())?);
        Some(unsafe { PtrMut::new(pointer) })
    }

    pub fn ticks(&self, entity: Entity) -> Option<ComponentTicks> {
        // SAFETY: a plain storage borrow excludes ordinary exclusive access;
        // callers of bind_view must not conflict with this tick read.
        unsafe { IndependentView { set: self }.ticks(entity) }
    }

    pub fn remove(&mut self, entity: Entity) -> Option<OwningPtr<'_>> {
        let slot = self.live_slot(entity.data())?;
        unsafe { generation(slot).store(0, Ordering::Release) };
        Some(unsafe { OwningPtr::new(self.value_at(slot)) })
    }

    /// Removes one initialized value without dropping it.
    /// # Safety
    /// The caller takes ownership and must use the address before the slot is reused
    /// or its backing storage is released.
    pub unsafe fn remove_raw(&mut self, entity: Entity) -> Option<*mut u8> {
        Some(self.remove(entity)?.as_non_null().as_ptr())
    }

    pub(crate) fn prepare_tracking(&self, tick: ChangeTick) -> Result<TickArrays, EcsError> {
        let mut ticks = TickArrays::with_domains(self.values.0.len());
        for (index, slot) in self.values.slots_from(0) {
            if unsafe { generation(slot).load(Ordering::Acquire) } & 1 != 0 {
                *ticks.alloc_tick(index)? = Some(tick);
            }
        }
        Ok(ticks)
    }

    pub(crate) fn take_one_for_shutdown(&mut self) -> Option<NonNull<u8>> {
        let start = self.shutdown_next?;
        let next = self
            .values
            .slots_from(start)
            .find(|&(_, slot)| (unsafe { generation(slot).load(Ordering::Acquire) } & 1) != 0);
        self.shutdown_next = next.and_then(|(index, _)| index.checked_add(1));
        let (_, slot) = next?;
        unsafe { generation(slot).store(0, Ordering::Release) };
        Some(self.value_at(slot))
    }

    /// Binds a view to the stable slot directory.
    /// # Safety
    /// No exclusive maintenance; appenders may initialize other slots.
    /// Value and tick accesses must obey each method's aliasing requirements.
    pub unsafe fn bind_view(&self) -> IndependentView<'_> {
        IndependentView { set: self }
    }

    pub(crate) unsafe fn detach_slot(
        &self,
        entity: Entity,
    ) -> Option<(NonNull<u8>, ComponentTicks)> {
        let slot = self.live_slot(entity.data())?;
        let ticks = self.ticks(entity)?;
        unsafe { generation(slot) }.store(0, Ordering::Release);
        Some((self.value_at(slot), ticks))
    }

    /// Prepares one unpublished slot without borrowing the whole backend mutably.
    /// # Safety
    /// The caller uniquely owns this physical entity slot until commit or abandonment
    /// and excludes exclusive maintenance on this backend.
    pub unsafe fn claim_insert(
        &self,
        entity: Entity,
    ) -> Result<IndependentInsertSlot<'_>, EcsError> {
        let key = entity.data();
        if !valid_key(key) {
            return Err(classified_error(
                ErrorKind::InvalidInput,
                "invalid independent entity generation",
            ));
        }
        let (domain, index) = addresses(key.index());
        let layout = self.values.domain(0).unwrap().element_layout();
        let values = self
            .values
            .prepare_domain(domain, || IndependentDomains::empty_values(layout))?;
        let slot = NonNull::new(values.load_alloc_ptr(index).map_err(raw_error)?)
            .expect("valid allocated slot");
        if unsafe { generation(slot.as_ptr()) }.load(Ordering::Acquire) != 0 {
            return Err(classified_error(
                ErrorKind::AlreadyExists,
                "independent slot is already occupied",
            ));
        }
        for ticks in [&self.added, &self.changed].into_iter().flatten() {
            ticks
                .prepare_domain(domain, Arr::new)?
                .load_alloc_ptr(index);
        }
        Ok(IndependentInsertSlot {
            set: self,
            key,
            slot,
        })
    }
}

impl IndependentInsertSlot<'_> {
    /// Address of the unpublished payload.
    pub fn value(&self) -> NonNull<u8> {
        self.set.value_at(self.slot.as_ptr())
    }

    /// Publishes the initialized payload and its ticks.
    /// # Safety
    /// The payload contains exactly one initialized value of the registered type.
    pub unsafe fn publish(self, ticks: ComponentTicks) {
        for (array, tick) in [
            (&self.set.added, ticks.added),
            (&self.set.changed, ticks.changed),
        ] {
            assert_eq!(
                array.is_some(),
                tick.is_some(),
                "independent tick shape mismatch"
            );
            if let Some(array) = array {
                *unsafe { array.load_tick(self.key.index()) } = tick;
            }
        }
        unsafe { generation(self.slot.as_ptr()) }.store(self.key.version(), Ordering::Release);
    }
}

impl IndependentStore for IndependentStorage {
    fn component(&self) -> ComponentId {
        self.component()
    }
    fn get(&self, entity: Entity) -> Option<Ptr<'_>> {
        self.get(entity)
    }
    fn get_mut(&mut self, entity: Entity) -> Option<PtrMut<'_>> {
        self.get_mut(entity)
    }
    fn prepare(&mut self, entity: Entity) -> Result<(), EcsError> {
        self.prepare(entity)
    }
    fn insert(&mut self, entity: Entity, value: OwningPtr<'_>) {
        self.insert(entity, value);
    }
    fn remove(&mut self, entity: Entity) -> Option<OwningPtr<'_>> {
        self.remove(entity)
    }
}

impl<'a> IndependentView<'a> {
    /// # Safety
    /// No overlapping writes to the value for the duration of the result.
    #[inline]
    pub unsafe fn read(&self, entity: Entity) -> Option<Ptr<'a>> {
        self.set.get(entity)
    }

    /// # Safety
    /// Exclusive access to this value and its tick slots for the duration of the result.
    pub unsafe fn write(&self, entity: Entity) -> Option<(PtrMut<'a>, ComponentTicksMut<'a>)> {
        let key = entity.data();
        let pointer = self.set.value_at(self.set.live_slot(key)?);
        let tick = |array: &'a TickArrays| {
            let tick = unsafe { array.load_tick(key.index()) };
            assert!(tick.is_some(), "uninitialized live independent tick");
            tick
        };
        let added = self.set.added.as_ref().map(tick);
        let changed = self.set.changed.as_ref().map(tick);
        Some((
            unsafe { PtrMut::new(pointer) },
            ComponentTicksMut { added, changed },
        ))
    }

    /// # Safety
    /// No live exclusive access or concurrent write to these tick slots.
    pub unsafe fn ticks(&self, entity: Entity) -> Option<ComponentTicks> {
        let key = entity.data();
        self.set.live_slot(key)?;
        let tick = |array: &TickArrays| {
            array
                .tick(key.index())
                .expect("uninitialized live independent tick")
        };
        Some(ComponentTicks {
            added: self.set.added.as_ref().map(tick),
            changed: self.set.changed.as_ref().map(tick),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(domain: u32, slot: u32) -> Entity {
        Entity::from(KeyData::new((domain << 20) | slot, 1))
    }

    fn insert(set: &mut IndependentStorage, entity: Entity, value: u32) {
        let mut value = value;
        // SAFETY: value 是唯一拥有者，测试随后不再读取原变量。
        unsafe {
            set.insert_raw(
                entity,
                &mut value as *mut u32 as *mut u8,
                std::alloc::Layout::new::<u32>(),
            )
        };
    }

    fn tick(value: u32) -> pi_ecs_types::change_detection::ChangeTick {
        pi_ecs_types::change_detection::ChangeTick::new(std::num::NonZeroU32::new(value).unwrap())
    }

    #[test]
    fn abandoned_preparation_leaves_a_zero_generation_and_capacity_can_be_reused() {
        let mut set = IndependentStorage::new(ComponentId(0), Layout::new::<u64>()).unwrap();
        let index = u32::MAX;
        let key = |generation| Entity::from(KeyData::new(index, generation));
        assert!(set.prepare(key(0)).is_err());
        assert!(set.prepare(key(2)).is_err());
        assert!(set.prepare(key(u32::MAX)).is_err());
        set.prepare(key(1)).unwrap();
        assert!(set.get(key(1)).is_none());
        assert!(set.get(key(2)).is_none());
        let slot = set.values.get(index).unwrap();
        assert_eq!(unsafe { generation(slot) }.load(Ordering::Relaxed), 0);

        let generation = 0x8000_0001;
        set.prepare(key(generation)).unwrap();
        let mut value = 317u64;
        unsafe {
            set.insert_raw(
                key(generation),
                std::ptr::from_mut(&mut value).cast(),
                Layout::new::<u64>(),
            )
        };
        assert!(set.get(key(1)).is_none());
        assert!(set.remove(key(1)).is_none());
        assert!(set.prepare(key(1)).is_err());
        assert_eq!(
            unsafe { *set.get(key(generation)).unwrap().as_ref::<u64>() },
            317
        );
        // The scan crosses empty domains and unallocated buckets to reach the last slot.
        assert_eq!(
            unsafe {
                set.take_one_for_shutdown()
                    .unwrap()
                    .cast::<u64>()
                    .as_ptr()
                    .read()
            },
            317
        );
        assert!(set.take_one_for_shutdown().is_none());
    }

    #[test]
    #[cfg(not(target_family = "wasm"))]
    fn shared_inserts_publish_only_initialized_slots_without_invalidating_existing_views() {
        let mut set =
            IndependentStorage::with_domains(ComponentId(0), Layout::new::<u32>(), 9).unwrap();
        set.added = Some(set.prepare_tracking(tick(1)).unwrap());
        set.changed = Some(set.prepare_tracking(tick(1)).unwrap());
        let write = |set: &IndependentStorage, domain, index, value| {
            let key = entity(domain, index);
            // SAFETY: each caller owns its fresh physical slot; there is no maintenance.
            unsafe {
                let claim = set.claim_insert(key).unwrap();
                claim.value().cast::<u32>().as_ptr().write(value);
                assert!(set.get(key).is_none());
                claim.publish(ComponentTicks {
                    added: Some(tick(4)),
                    changed: Some(tick(5)),
                });
            }
        };
        write(&set, 0, 1, 7);
        let old_key = entity(0, 1);
        let view = unsafe { set.bind_view() };
        let old = unsafe { view.read(old_key).unwrap().as_ref::<u32>() };
        let old_tick = set.changed.as_ref().unwrap().tick(old_key.data().index());
        let upcoming = entity(8, 32);
        let (ready, prepared) = std::sync::mpsc::channel();
        let (proceed, commit) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let set = &set;
            scope.spawn(move || {
                let claim = unsafe { set.claim_insert(upcoming).unwrap() };
                unsafe { claim.value().cast::<u32>().as_ptr().write(11) };
                ready.send(()).unwrap();
                commit.recv().unwrap();
                unsafe {
                    claim.publish(ComponentTicks {
                        added: Some(tick(6)),
                        changed: Some(tick(7)),
                    })
                };
            });
            scope.spawn(|| write(set, 0, 64, 9));
            scope.spawn(|| write(set, 8, 33, 13));
            prepared.recv().unwrap();
            assert!(set.get(upcoming).is_none());
            assert!(set.ticks(upcoming).is_none());
            proceed.send(()).unwrap();
            // The generation load, not the thread join, guards the payload and ticks.
            while set.get(upcoming).is_none() {
                std::thread::yield_now();
            }
            assert_eq!(unsafe { *set.get(upcoming).unwrap().as_ref::<u32>() }, 11);
            assert_eq!(set.ticks(upcoming).unwrap().changed, Some(tick(7)));
        });
        assert_eq!((*old, *old_tick), (7, Some(tick(5))));
        for (key, expected) in [(entity(0, 64), 9), (entity(8, 33), 13)] {
            assert_eq!(unsafe { *set.get(key).unwrap().as_ref::<u32>() }, expected);
        }
        assert!(
            set.get(Entity::from(KeyData::new(upcoming.data().index(), 3)))
                .is_none()
        );
    }

    #[test]
    fn overflow_growth_preserves_inline_and_overflow_slots_and_ticks() {
        let mut set = tracked();
        let mut addresses = Vec::new();
        for domain in [0, 1, 2, 8] {
            let key = entity(domain, 40);
            let mut value = domain + 10;
            set.prepare_tracked(key).unwrap();
            set.insert_tracked(
                key,
                unsafe { OwningPtr::from_raw(NonNull::from(&mut value).cast()) },
                ComponentTicks {
                    added: Some(tick(domain + 1)),
                    changed: Some(tick(17)),
                },
            );
            addresses.push((key, domain, set.get(key).unwrap().as_non_null()));
            if domain < 2 {
                assert!(set.values.domain(2).is_none());
            }
        }
        assert!(set.get(entity(5, 40)).is_none());
        for (key, domain, address) in addresses {
            let value = set.get(key).unwrap();
            assert_eq!(value.as_non_null(), address);
            assert_eq!(unsafe { *value.as_ref::<u32>() }, domain + 10);
            assert_eq!(set.ticks(key).unwrap().added, Some(tick(domain + 1)));
        }
        for expected in [10, 11, 12, 18] {
            let slot = set.take_one_for_shutdown().unwrap().cast::<u32>();
            assert_eq!(unsafe { slot.as_ptr().read() }, expected);
        }
        assert!(set.take_one_for_shutdown().is_none());
    }
    fn tracked() -> IndependentStorage {
        let mut storage =
            IndependentStorage::new(ComponentId(0), std::alloc::Layout::new::<u32>()).unwrap();
        let set = &mut storage;
        set.added = Some(TickArrays::with_domains(2));
        set.changed = Some(TickArrays::with_domains(2));
        storage
    }
    #[test]
    fn frozen_independent_view_checks_generation_and_keeps_distinct_writes() {
        use pi_ecs_types::change_detection::ComponentTicks;
        let mut storage = tracked();
        for slot in [2, 5] {
            let key = entity(1, slot);
            storage.prepare_tracked(key).unwrap();
            let mut value = slot;
            unsafe {
                storage.insert_tracked(
                    key,
                    OwningPtr::from_raw(NonNull::from(&mut value).cast()),
                    ComponentTicks {
                        added: Some(tick(4)),
                        changed: Some(tick(8)),
                    },
                );
            }
        }
        unsafe {
            let first = storage.bind_view();
            let second = storage.bind_view();
            assert_eq!(*first.read(entity(1, 2)).unwrap().as_ref::<u32>(), 2);
            assert!(
                first
                    .read(Entity::from(KeyData::new((1 << 20) | 2, 2)))
                    .is_none()
            );
            assert!(first.read(entity(1, 3)).is_none());
            assert_eq!(first.ticks(entity(1, 2)).unwrap().added, Some(tick(4)));
            let (mut a, at) = first.write(entity(1, 2)).unwrap();
            let a = a.as_mut::<u32>();
            let (mut b, bt) = second.write(entity(1, 5)).unwrap();
            let b = b.as_mut::<u32>();
            *a = 23;
            *b = 57;
            *at.changed.unwrap() = Some(tick(12));
            *bt.changed.unwrap() = Some(tick(15));
            assert_eq!((*a, *b), (23, 57));
        }
        let set = &mut storage;
        let (mut value, ticks) = unsafe { set.bind_view().write(entity(1, 2)).unwrap() };
        unsafe {
            assert_eq!(*value.as_mut::<u32>(), 23);
        }
        assert_eq!(*ticks.changed.unwrap(), Some(tick(12)));
    }

    #[test]
    fn independent_growth_preserves_live_slot_and_full_key() {
        let mut storage =
            IndependentStorage::new(ComponentId(0), std::alloc::Layout::new::<u32>()).unwrap();
        let first = entity(0, 1);
        storage.prepare(first).unwrap();
        let mut n = 41u32;
        storage.insert(first, unsafe {
            OwningPtr::from_raw(NonNull::from(&mut n).cast())
        });
        let address = storage.get(first).unwrap().as_non_null();

        // Grow the same domain's buckets and then the overflow directory.
        for index in 1024..1152 {
            let key = entity(0, index);
            storage.prepare(key).unwrap();
            let mut value = index;
            storage.insert(key, unsafe {
                OwningPtr::from_raw(NonNull::from(&mut value).cast())
            });
        }
        storage.prepare(entity(7, 0)).unwrap();
        let value = storage.get(first).unwrap();
        assert_eq!(value.as_non_null(), address);
        assert_eq!(unsafe { *value.as_ref::<u32>() }, 41);
        assert!(storage.get(Entity::from(KeyData::new(1, 2))).is_none());
    }

    #[test]
    fn tracked_install_rejects_bad_shape_before_moving_value() {
        use pi_ecs_types::change_detection::ComponentTicks;
        let mut storage = tracked();
        let key = entity(0, 2);
        storage.prepare_tracked(key).unwrap();
        let mut value = 66u32;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            storage.insert_tracked(
                key,
                OwningPtr::from_raw(NonNull::from(&mut value).cast()),
                ComponentTicks {
                    added: Some(tick(3)),
                    changed: None,
                },
            );
        }));
        assert!(result.is_err());
        assert!(storage.get(key).is_none());
        assert_eq!(value, 66);
        unsafe {
            storage.insert_tracked(
                key,
                OwningPtr::from_raw(NonNull::from(&mut value).cast()),
                ComponentTicks {
                    added: Some(tick(3)),
                    changed: Some(tick(3)),
                },
            );
        }
        assert_eq!(storage.ticks(key).unwrap().changed, Some(tick(3)));
        assert!(storage.prepare_tracked(key).is_err());
        assert_eq!(storage.ticks(key).unwrap().added, Some(tick(3)));
    }

    #[test]
    fn independent_ticks_support_each_tracking_shape() {
        use pi_ecs_types::change_detection::ComponentTicks;
        for (added, changed) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut storage = tracked();
            let set = &mut storage;
            if !added {
                set.added = None;
            }
            if !changed {
                set.changed = None;
            }
            let key = entity(0, 1);
            storage.prepare_tracked(key).unwrap();
            let mut value = 1u32;
            unsafe {
                storage.insert_tracked(
                    key,
                    OwningPtr::from_raw(NonNull::from(&mut value).cast()),
                    ComponentTicks {
                        added: added.then_some(tick(6)),
                        changed: changed.then_some(tick(6)),
                    },
                );
            }
            unsafe {
                let view = storage.bind_view();
                let snapshot = view.ticks(key).unwrap();
                assert_eq!(snapshot.added, added.then_some(tick(6)));
                assert_eq!(snapshot.changed, changed.then_some(tick(6)));
                let (_, slots) = view.write(key).unwrap();
                assert_eq!(slots.added.is_some(), added);
                assert_eq!(slots.changed.is_some(), changed);
            }
        }
    }

    #[test]
    fn tracked_install_preserves_ticks_and_transfers_ownership() {
        use pi_ecs_types::change_detection::ComponentTicks;
        let key = entity(1, 2);
        let mut source = tracked();
        source.prepare_tracked(key).unwrap();
        assert!(source.ticks(key).is_none());
        let mut value = 91u32;
        unsafe {
            source.insert_tracked(
                key,
                OwningPtr::from_raw(NonNull::from(&mut value).cast()),
                ComponentTicks {
                    added: Some(tick(4)),
                    changed: Some(tick(8)),
                },
            );
        }
        let snapshot = source.ticks(key).unwrap();
        assert_eq!(snapshot.added, Some(tick(4)));
        assert_eq!(snapshot.changed, Some(tick(8)));
        let mut target = tracked();
        target.prepare_tracked(key).unwrap();
        target.insert_tracked(key, source.remove(key).unwrap(), snapshot);
        assert!(source.get(key).is_none());
        assert_eq!(target.ticks(key).unwrap().changed, Some(tick(8)));
        unsafe {
            assert_eq!(*target.get(key).unwrap().as_ref::<u32>(), 91);
        }
    }

    #[test]
    fn tracked_prepare_keeps_entity_unpublished_and_failure_retryable() {
        let mut set =
            IndependentStorage::new(ComponentId(0), std::alloc::Layout::new::<u32>()).unwrap();
        let key = entity(2, 3);
        set.prepare_tracked(key).unwrap();
        assert!(set.get(key).is_none());
        assert!(set.prepared_value_slot(key).is_some());
        let mut bad = IndependentStorage::new(
            ComponentId(0),
            Layout::from_size_align(isize::MAX as usize / 2, 1).unwrap(),
        )
        .unwrap();
        let key = entity(0, 40);
        assert!(bad.prepare_tracked(key).is_err());
        assert!(bad.prepared_value_slot(key).is_none());
        assert!(bad.get(key).is_none());
    }

    // Seam: IndependentStorage 的 prepare/insert/get/remove 与 tracked 对应公开入口。
    // tracked 开关仅在构造夹具设置；不读取内部映射作为验收依据。
    fn prepared_tail_removal_preserves_ownership(tracking: bool) {
        use pi_ecs_types::change_detection::ComponentTicks;
        use std::{cell::Cell, mem::ManuallyDrop, rc::Rc};

        struct Value {
            id: u32,
            drops: Rc<Cell<[usize; 3]>>,
        }
        impl Drop for Value {
            fn drop(&mut self) {
                let mut counts = self.drops.get();
                counts[self.id as usize] += 1;
                self.drops.set(counts);
            }
        }
        fn install(set: &mut IndependentStorage, key: Entity, value: Value, tracking: bool) {
            let mut value = ManuallyDrop::new(value);
            // SAFETY: 唯一源值按已登记布局移入；源不再读取或析构。
            let pointer = unsafe { OwningPtr::from_raw(NonNull::from(&mut *value).cast()) };
            if tracking {
                set.insert_tracked(
                    key,
                    pointer,
                    ComponentTicks {
                        added: Some(tick(4)),
                        changed: Some(tick(8)),
                    },
                );
            } else {
                set.insert(key, pointer);
            }
        }
        let drops = Rc::new(Cell::new([0; 3]));
        let mut storage = if tracking {
            let mut storage =
                IndependentStorage::new(ComponentId(0), Layout::new::<Value>()).unwrap();
            storage.added = Some(TickArrays::with_domains(2));
            storage.changed = Some(TickArrays::with_domains(2));
            storage
        } else {
            IndependentStorage::new(ComponentId(0), std::alloc::Layout::new::<Value>()).unwrap()
        };
        let [a, b, c] = [entity(0, 2), entity(1, 5), entity(2, 7)];
        let prepare = |set: &mut IndependentStorage, key| {
            if tracking {
                set.prepare_tracked(key)
            } else {
                set.prepare(key)
            }
            .unwrap();
        };
        prepare(&mut storage, a);
        install(
            &mut storage,
            a,
            Value {
                id: 0,
                drops: drops.clone(),
            },
            tracking,
        );
        prepare(&mut storage, b);
        assert!(storage.get(b).is_none());
        assert!(storage.remove(b).is_none());
        // SAFETY: 已移出唯一拥有值，按真实类型消费后才继续结构操作。
        unsafe { storage.remove(a).unwrap().drop_as::<Value>() };
        assert_eq!(drops.get(), [1, 0, 0]);
        install(
            &mut storage,
            b,
            Value {
                id: 1,
                drops: drops.clone(),
            },
            tracking,
        );
        prepare(&mut storage, c);
        assert!(storage.get(c).is_none());
        install(
            &mut storage,
            c,
            Value {
                id: 2,
                drops: drops.clone(),
            },
            tracking,
        );
        for (key, id) in [(b, 1), (c, 2)] {
            // SAFETY: 按登记类型读取短借用，下一次结构操作前结束。
            unsafe {
                assert_eq!(
                    storage
                        .get(key)
                        .expect("已安装身份必须仍可见")
                        .as_ref::<Value>()
                        .id,
                    id
                )
            };
            let stale = Entity::from(KeyData::new(key.data().as_ffi() as u32, 2));
            assert!(storage.get(stale).is_none());
            assert!(storage.remove(stale).is_none());
            if tracking {
                let ticks = storage.ticks(key).unwrap();
                assert_eq!(ticks.added, Some(tick(4)));
                assert_eq!(ticks.changed, Some(tick(8)));
            }
        }
        assert!(storage.get(a).is_none());
        unsafe { storage.remove(b).unwrap().drop_as::<Value>() };
        assert!(storage.remove(b).is_none());
        assert_eq!(drops.get(), [1, 1, 0]);
        unsafe { assert_eq!(storage.get(c).unwrap().as_ref::<Value>().id, 2) };
        unsafe { storage.remove(c).unwrap().drop_as::<Value>() };
        assert!(storage.remove(c).is_none());
        drop(storage);
        assert_eq!(drops.get(), [1, 1, 1]);
    }

    #[test]
    fn ordinary_prepared_tail_survives_removal_and_next_install() {
        prepared_tail_removal_preserves_ownership(false);
    }

    #[test]
    fn tracked_prepared_tail_survives_removal_and_next_install() {
        prepared_tail_removal_preserves_ownership(true);
    }

    #[test]
    fn independent_insert_get_mutate_and_remove() {
        let mut set =
            IndependentStorage::new(ComponentId(0), std::alloc::Layout::new::<u32>()).unwrap();
        let first = entity(2, 3);
        let second = entity(2, 7);
        set.prepare(first).unwrap();
        set.prepare(second).unwrap();
        insert(&mut set, first, 11);
        insert(&mut set, second, 22);
        // SAFETY: 测试独占 set，指针来自已发布活值。
        unsafe {
            assert_eq!(*set.get(first).unwrap().as_ref::<u32>(), 11);
            *set.get_mut(second).unwrap().as_mut::<u32>() = 33;
        }
        // Removing one value does not move another.
        let removed = unsafe { set.remove_raw(first) }.unwrap();
        // SAFETY: 返回地址来自仍 initialization 的值，且已在测试中独占。
        unsafe { assert_eq!(*removed.cast::<u32>(), 11) };
        assert!(set.get(first).is_none());
        // SAFETY: second 仍是活值。
        unsafe { assert_eq!(*set.get(second).unwrap().as_ref::<u32>(), 33) };
        set.prepare(first).unwrap();
        insert(&mut set, first, 44);
        // SAFETY: first 重新插入后是活值。
        unsafe { assert_eq!(*set.get(first).unwrap().as_ref::<u32>(), 44) };
    }
}

impl IndependentStorage {
    pub(crate) fn age_change_ticks(&mut self, now: ChangeTick) {
        if self.added.is_none() && self.changed.is_none() {
            return;
        }
        for (index, slot) in self.values.slots_from(0) {
            if unsafe { generation(slot).load(Ordering::Acquire) } & 1 == 0 {
                continue;
            }
            for ticks in [&mut self.added, &mut self.changed].into_iter().flatten() {
                if let Some(tick) = ticks.tick_mut(index) {
                    now.rebase_expired(tick);
                }
            }
        }
    }
}
