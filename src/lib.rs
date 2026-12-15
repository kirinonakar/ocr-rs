//! Shared OCR and document processing library.
pub mod assets;
pub mod batch;
mod document;
pub mod locale;
pub use document::{Bar, Block, Cell, Document, Line, Page, Quad, Table, suitable_math};
pub mod export;
pub mod inference;
pub mod inline;
pub use export::Format;
pub mod source;
pub use source::Source;
mod control;
pub use assets::Assets;
pub use control::Control;
pub mod math;
pub mod output_options;
mod pdf_text;
pub mod translate;
