use crate::locale::tr;
use anyhow::{Result, ensure};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
pub struct Control {
    cancel: Arc<AtomicBool>,
    report: Arc<dyn Fn(String) + Send + Sync>,
}

impl Default for Control {
    fn default() -> Self {
        Self::new(|_| {})
    }
}

impl Control {
    pub fn new(report: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self {
            cancel: Arc::default(),
            report: Arc::new(report),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled(), tr("작업이 취소되었습니다", "Cancelled"));
        Ok(())
    }

    pub fn status(&self, message: impl Into<String>) {
        (self.report)(message.into());
    }
}
