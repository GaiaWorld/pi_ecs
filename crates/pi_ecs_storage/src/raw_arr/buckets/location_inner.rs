use super::{
    super::{BUCKETS, MAX_ENTRIES, SKIP, SKIP_BUCKET},
    Location,
};

impl Location {
    pub(super) const fn new_inner(bucket: usize, entry: usize) -> Self {
        let len = Self::bucket_len_inner(bucket);
        assert!(entry < len, "invalid entry");
        Self { bucket, entry, len }
    }
    pub(super) const fn of_inner(index: usize) -> Self {
        assert!(index <= MAX_ENTRIES, "exceeded maximum index");
        let skipped = index + SKIP;
        let bucket = (usize::BITS - skipped.leading_zeros()) as usize - SKIP_BUCKET - 1;
        let len = Self::bucket_len_inner(bucket);
        Self {
            bucket,
            entry: skipped - len,
            len,
        }
    }
    pub(super) const fn bucket_len_inner(bucket: usize) -> usize {
        assert!(bucket < BUCKETS, "invalid bucket");
        1usize << (bucket + SKIP_BUCKET)
    }
}
