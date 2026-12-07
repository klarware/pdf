pub mod backend;
pub mod backends;
pub mod diag;
pub mod error;
pub mod viewer;

pub use backend::{
    Bookmark, DocumentMetadata, NormalizedRect, PageSize, PdfBackend, RenderedPage, Rotation,
    SearchHit,
};
pub use backends::PdfiumDocument;
pub use error::CoreError;
pub use viewer::{FitMode, PdfViewer};
