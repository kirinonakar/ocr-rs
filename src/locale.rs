//! One desktop UI language, shared with the OCR and download workers.
//! Recognition prompts and document contents are independent of UI language.
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Ko,
    En,
}

static ENGLISH: AtomicBool = AtomicBool::new(false);

impl Language {
    pub fn activate(self) {
        ENGLISH.store(self == Self::En, Ordering::Relaxed);
    }
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn tr<'a>(ko: &'a str, en: &'a str) -> &'a str {
    if english() { en } else { ko }
}

#[macro_export]
macro_rules! message {
    ($ko:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::locale::english() {format!($en $(,$arg)*)} else {format!($ko $(,$arg)*)}
    }
}
