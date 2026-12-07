//! Backend-agnostic PDF document abstraction.
//!
//! All viewer state, caching, search, and GUI code depend strictly on `PdfBackend`,
//! keeping the Google PDFium implementation isolated and unit-testable with mocks.

use std::sync::Arc;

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
    pub rgba: Arc<[u8]>,
}

impl RenderedPage {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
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
    /// Union of two rectangles.
    pub fn union(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

/// Merge overlapping or adjacent per-character rectangles that lie on the same text line
/// into a single clean bounding box per line, without merging across wide column gaps.
pub fn merge_line_rects(mut rects: Vec<NormalizedRect>) -> Vec<NormalizedRect> {
    rects.sort_by(|a, b| a.y0.total_cmp(&b.y0).then_with(|| a.x0.total_cmp(&b.x0)));
    let mut merged: Vec<NormalizedRect> = Vec::new();
    for rect in rects {
        if let Some(existing) = merged
            .iter_mut()
            .rev()
            .find(|m| same_text_line_and_close(**m, rect))
        {
            *existing = existing.union(rect);
        } else {
            merged.push(rect);
        }
    }
    merged
}

fn same_text_line_and_close(a: NormalizedRect, b: NormalizedRect) -> bool {
    let h_a = (a.y1 - a.y0).max(1e-6);
    let h_b = (b.y1 - b.y0).max(1e-6);
    let overlap_y = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    if overlap_y < 0.4 * h_a.min(h_b) {
        return false;
    }
    let gap_x = (b.x0 - a.x1).max(a.x0 - b.x1).max(0.0);
    gap_x <= h_a.max(h_b) * 2.5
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_line_rects_unions_same_line_glyphs_and_keeps_separate_lines() {
        let glyphs = vec![
            NormalizedRect {
                x0: 0.10,
                y0: 0.20,
                x1: 0.12,
                y1: 0.23,
            },
            NormalizedRect {
                x0: 0.115,
                y0: 0.202,
                x1: 0.14,
                y1: 0.231,
            },
            NormalizedRect {
                x0: 0.14,
                y0: 0.199,
                x1: 0.17,
                y1: 0.23,
            },
            // Second wrapped line below
            NormalizedRect {
                x0: 0.10,
                y0: 0.26,
                x1: 0.15,
                y1: 0.29,
            },
        ];
        let merged = merge_line_rects(glyphs);
        assert_eq!(merged.len(), 2);
        assert!((merged[0].x0 - 0.10).abs() < 1e-5);
        assert!((merged[0].x1 - 0.17).abs() < 1e-5);
        assert!((merged[0].y0 - 0.199).abs() < 1e-5);
        assert!((merged[0].y1 - 0.231).abs() < 1e-5);
        assert!((merged[1].y0 - 0.26).abs() < 1e-5);
    }

    #[test]
    fn merge_line_rects_does_not_merge_across_columns() {
        let cols = vec![
            NormalizedRect {
                x0: 0.05,
                y0: 0.20,
                x1: 0.20,
                y1: 0.23,
            },
            // Same Y band, far right column (gap = 0.40 >> 2.5 * 0.03)
            NormalizedRect {
                x0: 0.60,
                y0: 0.20,
                x1: 0.75,
                y1: 0.23,
            },
        ];
        let merged = merge_line_rects(cols);
        assert_eq!(merged.len(), 2);
    }
}
