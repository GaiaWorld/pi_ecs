use super::*;
use crate::raw_arr::buckets::Location;

/// 只扫描桶目录；空桶一次跳至桶末，绝对尾部使用饱和加法裁剪。
fn segmented_next(owner: &SegmentedRawArr, next: &mut usize, end: usize) -> Option<RawArrSegment> {
    while *next < end {
        let start = *next;
        let prefix = owner.contiguous_len();
        if start < prefix {
            let stop = prefix.min(end);
            *next = stop;
            return Some(RawArrSegment {
                start,
                ptr: owner.storage.slot(owner.stride(), start),
                len: stop - start,
            });
        }
        let offset = start - prefix;
        if offset > crate::raw_arr::buckets::MAX_ENTRIES {
            *next = end;
            return None;
        }
        let location = Location::of(offset);
        let stop = start
            .saturating_add(location.len() - location.entry())
            .min(end);
        *next = stop;
        if let Some(ptr) = owner.buckets.get(&location) {
            return Some(RawArrSegment {
                start,
                ptr,
                len: stop - start,
            });
        }
    }
    None
}

impl SegmentedRawIter<'_> {
    pub(super) fn next_impl(&mut self) -> Option<<Self as Iterator>::Item> {
        let mut scan = self.next;
        let segment = segmented_next(self.owner, &mut scan, self.end);
        self.next = scan;
        let segment = segment?;
        // 本次只交出一槽；下一次重新定位仍为 O(1)，空桶只跳跃一次。
        self.next = segment.start + 1;
        Some((segment.start, segment.ptr))
    }
}
impl SegmentedRawSegments<'_> {
    pub(super) fn next_impl(&mut self) -> Option<<Self as Iterator>::Item> {
        segmented_next(self.owner, &mut self.next, self.end)
    }
}
