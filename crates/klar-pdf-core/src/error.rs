use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("PDFium library not found: {0}")]
    LibraryNotFound(String),
    #[error("PDF error: {0}")]
    Pdf(String),
    #[error("Password required or incorrect")]
    PasswordRequired,
    #[error("Invalid page index {index} (document has {page_count} pages)")]
    InvalidPage { index: usize, page_count: usize },
}
