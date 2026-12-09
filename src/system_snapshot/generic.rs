use crate::system_snapshot::{SystemSnapshot, SystemSnapshotter};

#[derive(Default)]
pub struct Generic {}

impl SystemSnapshotter for Generic {
    #[tracing::instrument(skip(self))]
    async fn snapshot(&self) -> SystemSnapshot {
        SystemSnapshot::default()
    }
}
