use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const CAPACITY: usize = 8;

/// Shared admission for network jobs owned by document tabs.
#[derive(Clone)]
pub(crate) struct NetworkAdmission(Arc<Semaphore>);

impl Default for NetworkAdmission {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(CAPACITY)))
    }
}

impl NetworkAdmission {
    pub(crate) fn try_admit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.0).try_acquire_owned().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_the_bound_and_releasing_a_job_restores_admission() {
        let admission = NetworkAdmission::default();
        let other_tab = admission.clone();
        let mut jobs: Vec<_> = (0..CAPACITY)
            .map(|_| admission.try_admit().unwrap())
            .collect();
        assert!(other_tab.try_admit().is_none());
        drop(jobs.pop());
        assert!(other_tab.try_admit().is_some());
    }
}
