#![deny(clippy::expect_used, clippy::unwrap_used)]

pub mod bidi;
pub mod dict;
pub mod document;
pub mod error;
pub mod geometry;
pub mod imageio;
pub mod layout;
pub mod onnx;
pub mod orientation;
pub mod pdf;
pub mod pico;
pub mod pipeline;
pub mod preprocess;
pub mod table;

pub use document::{MAX_DOCUMENT_CHARS, MAX_DOCUMENT_FILE_BYTES, extract_document};
pub use error::{OcrError, OcrResult};
pub use geometry::{BBox, Point};
pub use layout::{PageLayout, Region, RegionKind};
pub use orientation::Rotation;
pub use pipeline::{
    OcrEngine, OcrEngineConfig, PageResult, PageSource, PipelineProgress, PreviewImage,
};
pub use preprocess::{PreprocessConfig, Steps};
pub use table::{StructureDict, TableCell, TableStructure};
