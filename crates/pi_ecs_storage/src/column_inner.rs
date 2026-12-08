//! 列操作配对芯；结构操作要求独占维护授权。
//!
//! 冻结视图的派生结果不能跨越增长：
//! ```compile_fail
//! use pi_ecs_storage::column::Column;
//! use pi_ecs_types::component::ComponentId;
//! let mut column = Column::new(ComponentId(0), std::alloc::Layout::new::<u32>()).unwrap();
//! let view = unsafe { column.bind_view() };
//! column.prepare(1).unwrap();
//! let _ = unsafe { view.read(0) };
//! ```
use crate::{
    column::Column,
    compact::RowCompactionPlan,
    ptr::{OwningPtr, Ptr, PtrMut},
};
use pi_ecs_types::{
    change_detection::{ChangeTick, ComponentTicksMut},
    error::EcsError,
};
use std::ptr::NonNull;

impl Column {
    pub(super) fn enable_tracking_inner(&mut self, added: bool, changed: bool) {
        assert!(!*self.dirty.get_mut() && self.buffer.contiguous_len() == 0);
        self.added = added.then(pi_arr::Arr::new);
        self.changed = changed.then(pi_arr::Arr::new);
    }
}

impl super::ColumnView<'_> {
    pub(super) fn scan_prefix_inner(mut self, end: usize) -> Self {
        self.scan = Some(super::ColumnScan {
            end,
            stride: self.values.stride(),
            segment: std::cell::Cell::new(None),
        });
        self
    }
}

unsafe fn noop_init(_value: *mut u8) {}

#[cfg(test)]
mod view_tests {
    use super::*;
    use std::{alloc::Layout, num::NonZeroU32};
    fn tick(value: u32) -> ChangeTick {
        ChangeTick::new(NonZeroU32::new(value).unwrap())
    }

    #[test]
    fn growth_preserves_existing_value_and_tick_addresses() {
        let mut column = Column::new(
            pi_ecs_types::component::ComponentId(0),
            Layout::new::<u32>(),
        )
        .unwrap();
        column.changed = Some(pi_arr::Arr::new());
        column.prepare(0).unwrap();
        let mut value = 37u32;
        unsafe { column.insert_raw(0, (&mut value as *mut u32).cast(), Layout::new::<u32>()) };
        column.set_ticks(0, None, Some(tick(5)));
        let value_slot = unsafe { column.get(0) }.as_non_null();
        let tick_slot = std::ptr::from_ref(column.changed.as_ref().unwrap().get(0).unwrap());

        column.prepare(1024).unwrap();

        let value = unsafe { column.get(0) };
        assert_eq!(value.as_non_null(), value_slot);
        assert_eq!(unsafe { *value.as_ref::<u32>() }, 37);
        let changed = column.changed.as_ref().unwrap().get(0).unwrap();
        assert_eq!(std::ptr::from_ref(changed), tick_slot);
        assert_eq!(*changed, Some(tick(5)));
    }

    #[test]
    fn distinct_slots_keep_value_and_tick_writes_independent() {
        let mut column = Column::new(
            pi_ecs_types::component::ComponentId(0),
            Layout::new::<u32>(),
        )
        .unwrap();
        column.added = Some(pi_arr::Arr::new());
        column.changed = Some(pi_arr::Arr::new());
        for row in 0..2 {
            column.prepare(row).unwrap();
            let mut value = 10u32 + row as u32;
            unsafe {
                column.insert_raw(row, (&mut value as *mut u32).cast(), Layout::new::<u32>());
            }
            column.set_ticks(row, Some(tick(2)), Some(tick(3)));
        }
        unsafe {
            let first = column.bind_view();
            let second = column.bind_view();
            let snapshot = first.ticks(0);
            assert_eq!(snapshot.added, Some(tick(2)));
            let (mut a, at) = first.write(0);
            let a = a.as_mut::<u32>();
            let (mut b, bt) = second.write(1);
            let b = b.as_mut::<u32>();
            *a = 41;
            *b = 53;
            *at.changed.unwrap() = Some(tick(7));
            *bt.changed.unwrap() = Some(tick(9));
            assert_eq!((*a, *b), (41, 53));
            assert_eq!(first.ticks(0).changed, Some(tick(7)));
            assert_eq!(second.ticks(1).changed, Some(tick(9)));
        }
    }

    #[test]
    fn untracked_view_has_no_tick_slots() {
        let mut column =
            Column::new(pi_ecs_types::component::ComponentId(0), Layout::new::<()>()).unwrap();
        column.prepare(0).unwrap();
        unsafe {
            column.insert_raw(
                0,
                NonNull::<()>::dangling().as_ptr().cast(),
                Layout::new::<()>(),
            );
            let view = column.bind_view();
            assert!(view.ticks(0).added.is_none());
            let (_, ticks) = view.write(0);
            assert!(ticks.added.is_none() && ticks.changed.is_none());
        }
    }
}

impl Column {
    pub(crate) fn prepare_compacted_buffer(
        &self,
        capacity: usize,
    ) -> Result<crate::raw_arr::SegmentedRawArr, EcsError> {
        // Raw buffers do not own component destruction. The replacement is still empty.
        unsafe {
            crate::raw_arr::SegmentedRawArr::with_capacity(
                self.buffer.element_layout(),
                noop_init,
                None,
                capacity,
            )
        }
        .map_err(|cause| {
            pi_ecs_types::error::Report::new(pi_ecs_types::error::ErrorKind::ResourceExhausted)
                .attach_opaque(cause)
        })
    }

    pub(crate) fn install_compacted_buffer(
        &mut self,
        len: usize,
        buffer: crate::raw_arr::SegmentedRawArr,
    ) {
        let stride = self.buffer.stride();
        if stride != 0 && len != 0 {
            let target = buffer.get(0).expect("已准备压缩列缺失");
            for segment in self.buffer.segments(0..len) {
                // The post-settle prefix is live and the replacement is a distinct allocation.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        segment.ptr,
                        target.add(segment.start * stride),
                        segment.len * stride,
                    )
                };
            }
        }
        self.buffer = buffer;
        *self.dirty.get_mut() = false;
    }
    pub(super) fn new_inner(
        component: pi_ecs_types::component::ComponentId,
        layout: std::alloc::Layout,
    ) -> Result<Column, EcsError> {
        // SAFETY: 空槽 init 不构造业务值；drop 为 None，列不自动析构未知类型。
        let buffer = unsafe { crate::raw_arr::SegmentedRawArr::new(layout, noop_init, None) };
        Ok(Column {
            component,
            buffer,
            dirty: std::sync::atomic::AtomicBool::new(false),
            added: None,
            changed: None,
        })
    }
}

impl Column {
    pub(super) fn get_inner(column: &Column, row: usize) -> Ptr<'_> {
        let ptr = column.buffer.get(row).expect("Column::get 要求活行已准备");
        // SAFETY: 活行已写入且借用由调用方约束。
        unsafe { Ptr::new(NonNull::new_unchecked(ptr)) }
    }
}

impl Column {
    pub(super) fn get_mut_inner(column: &mut Column, row: usize) -> PtrMut<'_> {
        let ptr = column
            .buffer
            .get(row)
            .expect("Column::get_mut 要求活行已准备");
        // SAFETY: 独占借用由 &mut column 保证。
        unsafe { PtrMut::new(NonNull::new_unchecked(ptr)) }
    }
}

impl Column {
    pub(super) fn get_mut_with_ticks_inner<'a>(
        column: &'a mut Column,
        row: usize,
    ) -> (PtrMut<'a>, ComponentTicksMut<'a>) {
        let ptr = column
            .buffer
            .get(row)
            .expect("Column::get_mut_with_ticks 要求活行已准备");
        let added = column.added.as_mut().and_then(|ticks| ticks.get_mut(row));
        let changed = column.changed.as_mut().and_then(|ticks| ticks.get_mut(row));
        // SAFETY: buffer/added/changed 是不同字段，row 由同一独占列借用约束。
        let value = unsafe { PtrMut::new(NonNull::new_unchecked(ptr)) };
        (value, ComponentTicksMut { added, changed })
    }
}

impl Column {
    pub(crate) fn prepare_inner(
        column: &Column,
        row: usize,
        registration: Option<crate::storage::DirtyRegistration<'_>>,
    ) -> Result<(), EcsError> {
        column.buffer.load_alloc_ptr(row).map_err(|error| {
            use pi_ecs_types::error::{ErrorKind, Report};
            let kind = match error {
                crate::raw_arr::RawArrError::InvalidRange => ErrorKind::InvalidInput,
                _ => ErrorKind::ResourceExhausted,
            };
            Report::new(kind)
                .attach_opaque(error)
                .attach("本地 raw_arr 列准备失败")
        })?;
        if row >= column.buffer.contiguous_len() {
            if let Some((queue, id)) = registration {
                // Settle owns the queue exclusively and cannot run before all preparations finish.
                if !column
                    .dirty
                    .swap(true, std::sync::atomic::Ordering::Relaxed)
                {
                    queue.push(id);
                }
            }
        }
        for ticks in [column.added.as_ref(), column.changed.as_ref()]
            .into_iter()
            .flatten()
        {
            ticks.load_alloc_ptr(row);
        }
        Ok(())
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
#[test]
fn shared_preparation_keeps_live_value_and_tick_borrows() {
    use pi_ecs_types::{change_detection::ChangeTick, component::ComponentId};
    use std::alloc::Layout;
    use std::sync::atomic::Ordering;

    let mut column = Column::new(ComponentId(0), Layout::new::<u64>()).unwrap();
    column.enable_tracking(true, true);
    column.prepare(0).unwrap();
    let mut input = 37u64;
    unsafe {
        column.insert_raw(
            0,
            std::ptr::from_mut(&mut input).cast(),
            Layout::new::<u64>(),
        );
    }
    column.set_ticks(0, Some(ChangeTick::INITIAL), Some(ChangeTick::INITIAL));
    let queue = pi_append_vec::AppendVec::default();
    let key = crate::storage::DirtyColumn {
        archetype: pi_ecs_types::entity::ArchetypeId {
            table: pi_ecs_types::entity::TableId(0),
            variant: pi_ecs_types::entity::VariantId(0),
        },
        column: crate::table::ColumnId(0),
    };
    // SAFETY: only row 0 is borrowed; the workers allocate other rows and never compact.
    let view = unsafe { column.bind_view() };
    let (value, ticks) = unsafe { view.write(0) };
    let value = unsafe { value.as_non_null().cast::<u64>().as_mut() };
    let changed = ticks.changed.unwrap();
    std::thread::scope(|scope| {
        let column = &column;
        let queue = &queue;
        scope.spawn(move || Column::prepare_inner(column, 64, Some((queue, key))).unwrap());
        scope.spawn(move || Column::prepare_inner(column, 129, Some((queue, key))).unwrap());
        *value += 5;
        *changed = Some(ChangeTick::INITIAL.next());
    });
    assert_eq!(*value, 42);
    assert_eq!(*changed, Some(ChangeTick::INITIAL.next()));
    assert_eq!(queue.len(), 1);
    assert!(column.dirty.load(Ordering::Relaxed));
}

impl Column {
    pub(super) fn insert_inner(column: &mut Column, row: usize, value: OwningPtr<'_>) {
        let target = column
            .buffer
            .get(row)
            .expect("Column::insert 要求目标槽已准备");
        let layout = column.buffer.element_layout();
        let target = NonNull::new(target).expect("已准备的列槽地址为空");
        // SAFETY: target 是同一布局的空槽，value 是唯一拥有值，源与目标不重叠。
        unsafe { OwningPtr::move_into_layout(value, target, layout) };
    }
}

impl Column {
    pub(super) fn remove_inner(column: &mut Column, row: usize) -> OwningPtr<'_> {
        let source = column.buffer.get(row).expect("Column::remove 要求活行");
        // SAFETY: 值仍初始化，调用方取得唯一移出责任。
        unsafe { OwningPtr::new(NonNull::new_unchecked(source)) }
    }
}

impl Column {
    pub(super) fn compact_rows_inner(column: &mut Column, plan: &RowCompactionPlan) {
        // 只移动计划中的活行，不重建分段分配。
        for action in &plan.moves {
            let source = action.source.index() as usize;
            let target = action.target.index() as usize;
            let bytes = column.buffer.element_layout().size();
            if bytes != 0 {
                // SAFETY: 公共计划保证源活、目标为空且不同；仅转移责任，不析构。
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        column.buffer.get(source).expect("源槽缺失"),
                        column.buffer.get(target).expect("目标槽缺失"),
                        bytes,
                    )
                };
            }
            for ticks in [&mut column.added, &mut column.changed]
                .into_iter()
                .flatten()
            {
                let value = ticks.get_mut(source).expect("源 tick 缺失").take();
                *ticks.get_mut(target).expect("目标 tick 缺失") = value;
            }
        }
        for ticks in [&mut column.added, &mut column.changed]
            .into_iter()
            .flatten()
        {
            for (_, slot) in ticks.slice_mut(plan.len..plan.old_len) {
                *slot = None;
            }
        }
    }
}

impl Column {
    pub(super) unsafe fn insert_raw_inner(
        column: &mut Column,
        row: usize,
        source: *mut u8,
        layout: std::alloc::Layout,
    ) {
        let target = column
            .buffer
            .get(row)
            .expect("Column::insert_raw 要求目标槽已准备");
        if layout.size() != 0 {
            unsafe { std::ptr::copy_nonoverlapping(source, target, layout.size()) };
        }
    }
}

impl Column {
    pub(super) fn set_ticks_inner(
        column: &mut Column,
        row: usize,
        added: Option<pi_ecs_types::change_detection::ChangeTick>,
        changed: Option<pi_ecs_types::change_detection::ChangeTick>,
    ) {
        if let (Some(ticks), Some(value)) = (column.added.as_mut(), added) {
            if let Some(slot) = ticks.get_mut(row) {
                *slot = Some(value);
            }
        }
        if let (Some(ticks), Some(value)) = (column.changed.as_mut(), changed) {
            if let Some(slot) = ticks.get_mut(row) {
                *slot = Some(value);
            }
        }
    }
}

impl Column {
    pub(super) unsafe fn remove_raw_inner(column: &mut Column, row: usize) -> *mut u8 {
        column.buffer.get(row).expect("Column::remove_raw 要求活行")
    }
}

impl Column {
    pub(super) unsafe fn remove_raw_with_ticks_inner(
        column: &mut Column,
        row: usize,
    ) -> (
        *mut u8,
        Option<pi_ecs_types::change_detection::ChangeTick>,
        Option<pi_ecs_types::change_detection::ChangeTick>,
    ) {
        let pointer = column.buffer.get(row).expect("Column::remove_raw 要求活行");
        let added = column
            .added
            .as_ref()
            .and_then(|ticks| ticks.get(row).copied())
            .flatten();
        let changed = column
            .changed
            .as_ref()
            .and_then(|ticks| ticks.get(row).copied())
            .flatten();
        (pointer, added, changed)
    }
}

impl Column {
    pub(super) fn bind_view_inner(&self) -> super::ColumnView<'_> {
        super::ColumnView {
            component: self.component,
            values: &self.buffer,
            added: self.added.as_ref(),
            changed: self.changed.as_ref(),
            scan: None,
        }
    }
}
impl<'a> super::ColumnView<'a> {
    #[inline]
    fn value_address(&self, row: usize) -> *mut u8 {
        if let Some(scan) = &self.scan {
            if let Some(segment) = scan.segment.get() {
                let offset = row.wrapping_sub(segment.start);
                if offset < segment.len {
                    // SAFETY: the segment belongs to this frozen column and offset is in bounds.
                    return unsafe { segment.ptr.add(offset * scan.stride) };
                }
            }
            if row < scan.end {
                let segment = self
                    .values
                    .segments(row..scan.end)
                    .next()
                    .filter(|segment| segment.start == row)
                    .expect("活列值槽必须已准备");
                scan.segment.set(Some(segment));
                return segment.ptr;
            }
        }
        self.values.get(row).expect("活列值槽必须已准备")
    }

    pub(super) fn read_inner(&self, row: usize) -> Ptr<'a> {
        let pointer = self.value_address(row);
        // SAFETY: 冻结视图及调用方授权保证该单槽的存活、类型与共享访问。
        unsafe { Ptr::new(NonNull::new(pointer).expect("RawArr 非空槽地址")) }
    }
    pub(super) fn write_inner(&self, row: usize) -> (PtrMut<'a>, ComponentTicksMut<'a>) {
        let pointer = self.value_address(row);
        // 先完成全部布局验证，再兑现独占 tick；不借整列或整个数组。
        for array in [self.added, self.changed].into_iter().flatten() {
            assert!(
                array.get(row).expect("活列 tick 槽缺失").is_some(),
                "活列 tick 未初始化"
            );
        }
        // SAFETY: 调用方保证本行值及 tick 唯一，后端冻结，只创建单槽引用。
        unsafe {
            let added = self
                .added
                .map(|array| array.load(row).expect("已验证 Added 槽"));
            let changed = self
                .changed
                .map(|array| array.load(row).expect("已验证 Changed 槽"));
            (
                PtrMut::new(NonNull::new(pointer).expect("RawArr 非空槽地址")),
                ComponentTicksMut { added, changed },
            )
        }
    }
}

impl super::ColumnMaintenance<'_> {
    pub(super) unsafe fn maintenance_get(&mut self, row: usize) -> Ptr<'_> {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).get(row) }
    }
    pub(super) unsafe fn maintenance_get_mut(&mut self, row: usize) -> PtrMut<'_> {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).get_mut(row) }
    }
    pub(super) fn maintenance_prepare(&mut self, row: usize) -> Result<(), EcsError> {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { Column::prepare_inner(&*self.slot.get(), row, self.registration) }
    }
    pub(super) unsafe fn maintenance_insert(&mut self, row: usize, value: OwningPtr<'_>) {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).insert(row, value) }
    }
    pub(super) unsafe fn maintenance_remove(&mut self, row: usize) -> OwningPtr<'_> {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).remove(row) }
    }
    pub(super) unsafe fn maintenance_insert_raw(
        &mut self,
        row: usize,
        source: *mut u8,
        layout: std::alloc::Layout,
    ) {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).insert_raw(row, source, layout) }
    }
    pub(super) fn maintenance_set_ticks(
        &mut self,
        row: usize,
        added: Option<ChangeTick>,
        changed: Option<ChangeTick>,
    ) {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).set_ticks(row, added, changed) }
    }
    pub(super) unsafe fn maintenance_remove_raw(&mut self, row: usize) -> *mut u8 {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).remove_raw(row) }
    }
    pub(super) unsafe fn maintenance_remove_raw_with_ticks(
        &mut self,
        row: usize,
    ) -> (*mut u8, Option<ChangeTick>, Option<ChangeTick>) {
        // SAFETY: 受限维护借用保证独占操作，原槽协议前提沿用；不替换容器。
        unsafe { (&mut *self.slot.get()).remove_raw_with_ticks(row) }
    }
}

impl super::ColumnView<'_> {
    pub(super) fn ticks_inner(&self, row: usize) -> pi_ecs_types::change_detection::ComponentTicks {
        let read = |array: &pi_arr::Arr<Option<ChangeTick>>| {
            Some(
                array
                    .get(row)
                    .expect("活列 tick 槽缺失")
                    .expect("活列 tick 未初始化"),
            )
        };
        pi_ecs_types::change_detection::ComponentTicks {
            added: self.added.and_then(read),
            changed: self.changed.and_then(read),
        }
    }
}
