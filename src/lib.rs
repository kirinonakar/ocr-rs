//! Shared OCR and document processing library.
pub mod assets;
pub mod batch;
pub mod locale;
mod document;
pub use document::{Block, Document, Line, Page, Quad};
pub mod inference;
pub mod export;
pub use export::Format;
pub mod source;
pub use source::Source;
mod control;
pub use control::Control;
pub use assets::Assets;
