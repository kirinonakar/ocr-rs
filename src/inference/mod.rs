mod chart;
mod circles;
mod correction;
mod detector;
mod engine;
pub(crate) mod ffi;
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
pub use vl::Recognizer;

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
