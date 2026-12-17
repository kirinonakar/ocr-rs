mod chart;
mod circles;
mod correction;
mod detector;
mod engine;
pub(crate) mod ffi;
mod fusion;
mod geometry;
mod layout;
mod order;
mod rectify;
pub(crate) mod refine;
mod structure;
pub use engine::Engine;
mod vl;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::{env, sync::LazyLock};
pub use vl::Recognizer;

/// Read the tracing switch once; it is a process-wide debugging flag.
pub(crate) fn trace() -> bool {
    static TRACE: LazyLock<bool> = LazyLock::new(|| env::var_os("OCR_RS_TRACE").is_some());
    *TRACE
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    #[default]
    Auto,
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Auto,
    Text,
    Formula,
    Table,
    Chart,
    Spotting,
    Seal,
}

impl Mode {
    pub fn prompt(self) -> &'static str {
        match self {
            Self::Auto | Self::Text => "OCR:",
            Self::Formula => "Formula Recognition:",
            Self::Table => "Table Recognition:",
            Self::Chart => "Chart Recognition:",
            Self::Seal => "Seal Recognition:",
            Self::Spotting => "Spotting:",
        }
    }
}
