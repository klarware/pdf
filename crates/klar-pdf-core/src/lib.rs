pub mod backend;
pub mod backends;
pub mod diag;
pub mod error;
pub mod password_store;
pub mod viewer;

pub use backend::{
    Bookmark, DocumentMetadata, NormalizedRect, PageSize, PdfBackend, RenderedPage, Rotation,
    SearchHit,
};
pub use backends::PdfiumDocument;
pub use error::CoreError;
pub use password_store::{
    KeyringPasswordStore, MemoryPasswordStore, PasswordStore, document_key_for_bytes,
    document_key_for_file,
};
pub use viewer::{FitMode, PdfViewer};
