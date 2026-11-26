use super::{InsertConfig, PartitionId};

impl InsertConfig {
    pub(super) fn default_inner() -> Self {
        Self {
            partition: PartitionId(0),
        }
    }
}
