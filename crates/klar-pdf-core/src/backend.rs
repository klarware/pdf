//! Backend-agnostic PDF document abstraction.
//!
//! All viewer state, caching, search, and GUI code depend strictly on `PdfBackend`,
//! keeping the Google PDFium implementation isolated and unit-testable with mocks.

use crate::error::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Rotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl Rotation {
    pub fn cw(self) -> Self {
        match self {
            Rotation::Deg0 => Rotation::Deg90,
            Rotation::Deg90 => Rotation::Deg180,
            Rotation::Deg180 => Rotation::Deg270,
            Rotation::Deg270 => Rotation::Deg0,
        }
    }

    pub fn ccw(self) -> Self {
        match self {
            Rotation::Deg0 => Rotation::Deg270,
            Rotation::Deg90 => Rotation::Deg0,
            Rotation::Deg180 => Rotation::Deg90,
            Rotation::Deg270 => Rotation::Deg180,
        }
    }

    pub fn degrees(self) -> u16 {
        match self {
            Rotation::Deg0 => 0,
            Rotation::Deg90 => 90,
            Rotation::Deg180 => 180,
            Rotation::Deg270 => 270,
        }
    }
}

/// Page dimensions in PDF points (1/72 inch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width_pt: f32,
    pub height_pt: f32,
}

impl PageSize {
    pub fn rotated(self, rotation: Rotation) -> Self {
        match rotation {
            Rotation::Deg0 | Rotation::Deg180 => self,
            Rotation::Deg90 | Rotation::Deg270 => Self {
                width_pt: self.height_pt,
                height_pt: self.width_pt,
            },
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub creator: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub title: String,
    pub page_index: Option<usize>,
    pub depth: usize,
}

#[derive(Debug, Clone)]
pub struct RenderedPage {
    pub page_index: usize,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Rectangle in normalized top-left page coordinates (`[0.0, 1.0]` on both axes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl NormalizedRect {
    /// Transform this unrotated page rectangle into the given display rotation.
    pub fn rotated(self, rotation: Rotation) -> Self {
        match rotation {
            Rotation::Deg0 => self,
            Rotation::Deg90 => Self {
                x0: 1.0 - self.y1,
                y0: self.x0,
                x1: 1.0 - self.y0,
                y1: self.x1,
            },
            Rotation::Deg180 => Self {
                x0: 1.0 - self.x1,
                y0: 1.0 - self.y1,
                x1: 1.0 - self.x0,
                y1: 1.0 - self.y0,
            },
            Rotation::Deg270 => Self {
                x0: self.y0,
                y0: 1.0 - self.x1,
                x1: self.y1,
                y1: 1.0 - self.x0,
            },
        }
    }
}

/// A single search match occurrence on a page, with one or more highlight rectangles
/// (multi-line matches span multiple rectangles).
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub page_index: usize,
    pub rects: Vec<NormalizedRect>,
}

/// Trait implemented by any PDF engine (Google PDFium, or a mock backend in tests).
pub trait PdfBackend: Send + Sync {
    fn page_count(&self) -> usize;
    fn page_size(&self, page_index: usize) -> Result<PageSize, CoreError>;
    fn metadata(&self) -> DocumentMetadata;
    fn bookmarks(&self) -> Vec<Bookmark>;
    fn render_page(
        &self,
        page_index: usize,
        target_width: u32,
        rotation: Rotation,
    ) -> Result<RenderedPage, CoreError>;
    fn extract_page_text(&self, page_index: usize) -> Result<String, CoreError>;

    /// Search all pages for `query` (case-insensitive) and return per-occurrence hits
    /// with highlight bounding boxes when supported by the backend.
    fn search_document(&self, query: &str) -> Result<Vec<SearchHit>, CoreError> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let mut hits = Vec::new();
        for i in 0..self.page_count() {
            let text = self.extract_page_text(i)?.to_lowercase();
            let mut offset = 0;
            while let Some(pos) = text[offset..].find(&needle) {
                hits.push(SearchHit {
                    page_index: i,
                    rects: Vec::new(),
                });
                offset += pos + needle.len().max(1);
            }
        }
        Ok(hits)
    }
}
