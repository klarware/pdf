//! Backend-agnostic PDF viewer state: navigation, zoom/fit, rotation, bounded LRU
//! page bitmap cache, and full-document text search.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use crate::backend::{
    Bookmark, DocumentMetadata, NormalizedRect, PageSize, PdfBackend, RenderedPage, Rotation,
    SearchHit,
};
use crate::error::CoreError;

const MAX_CACHED_PAGES: usize = 12;
const MAX_CACHE_BYTES: usize = 128 * 1024 * 1024; // 128 MiB
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitMode {
    FitWidth,
    FitPage,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    page_index: usize,
    target_width: u32,
    rotation: Rotation,
}

pub struct PdfViewer {
    backend: Option<Arc<dyn PdfBackend>>,
    path: Option<PathBuf>,
    current_page: usize,
    rotation: Rotation,
    fit_mode: FitMode,
    custom_zoom: f32,
    cache: VecDeque<(CacheKey, RenderedPage)>,
    cache_bytes: usize,
    search_query: String,
    search_matches: Vec<SearchHit>,
    active_match: Option<usize>,
}

impl Default for PdfViewer {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfViewer {
    pub fn new() -> Self {
        Self {
            backend: None,
            path: None,
            current_page: 0,
            rotation: Rotation::Deg0,
            fit_mode: FitMode::FitWidth,
            custom_zoom: 1.0,
            cache: VecDeque::with_capacity(MAX_CACHED_PAGES),
            cache_bytes: 0,
            search_query: String::new(),
            search_matches: Vec::new(),
            active_match: None,
        }
    }

    pub fn load_backend(&mut self, backend: Arc<dyn PdfBackend>, path: Option<PathBuf>) {
        self.backend = Some(backend);
        self.path = path;
        self.current_page = 0;
        self.rotation = Rotation::Deg0;
        self.fit_mode = FitMode::FitWidth;
        self.custom_zoom = 1.0;
        self.cache.clear();
        self.cache_bytes = 0;
        self.search_query.clear();
        self.search_matches.clear();
        self.active_match = None;
    }

    pub fn backend(&self) -> Option<Arc<dyn PdfBackend>> {
        self.backend.as_ref().map(Arc::clone)
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }

    pub fn page_count(&self) -> usize {
        self.backend.as_ref().map_or(0, |b| b.page_count())
    }

    pub fn current_page(&self) -> usize {
        self.current_page
    }

    pub fn rotation(&self) -> Rotation {
        self.rotation
    }

    pub fn fit_mode(&self) -> FitMode {
        self.fit_mode
    }

    pub fn metadata(&self) -> DocumentMetadata {
        self.backend
            .as_ref()
            .map(|b| b.metadata())
            .unwrap_or_default()
    }

    pub fn bookmarks(&self) -> Vec<Bookmark> {
        self.backend
            .as_ref()
            .map(|b| b.bookmarks())
            .unwrap_or_default()
    }

    pub fn current_page_size(&self) -> Option<PageSize> {
        let b = self.backend.as_ref()?;
        b.page_size(self.current_page)
            .ok()
            .map(|s| s.rotated(self.rotation))
    }

    /// Compute the effective scale (1.0 = 96 DPI / 1.333 px per pt) for the given viewport.
    pub fn effective_zoom(&self, viewport_w: f32, viewport_h: f32) -> f32 {
        let Some(size) = self.current_page_size() else {
            return 1.0;
        };
        let base_w = (size.width_pt * (96.0 / 72.0)).max(1.0);
        let base_h = (size.height_pt * (96.0 / 72.0)).max(1.0);
        let avail_w = (viewport_w - 48.0).max(100.0);
        let avail_h = (viewport_h - 32.0).max(100.0);
        match self.fit_mode {
            FitMode::FitWidth => (avail_w / base_w).clamp(MIN_ZOOM, MAX_ZOOM),
            FitMode::FitPage => (avail_w / base_w)
                .min(avail_h / base_h)
                .clamp(MIN_ZOOM, MAX_ZOOM),
            FitMode::Custom => self.custom_zoom.clamp(MIN_ZOOM, MAX_ZOOM),
        }
    }

    /// Target raster width in physical pixels for the current page, viewport, and DPI scale.
    pub fn target_render_width(&self, viewport_w: f32, viewport_h: f32, scale_factor: f32) -> u32 {
        let Some(size) = self.current_page_size() else {
            return 800;
        };
        let zoom = self.effective_zoom(viewport_w, viewport_h);
        let base_w = (size.width_pt * (96.0 / 72.0)).max(1.0);
        ((base_w * zoom * scale_factor.max(1.0)).round() as u32).clamp(128, 8192)
    }

    pub fn next_page(&mut self) -> bool {
        let count = self.page_count();
        if count > 0 && self.current_page + 1 < count {
            self.current_page += 1;
            true
        } else {
            false
        }
    }

    pub fn prev_page(&mut self) -> bool {
        if self.current_page > 0 {
            self.current_page -= 1;
            true
        } else {
            false
        }
    }

    pub fn go_to_page(&mut self, index: usize) -> bool {
        let count = self.page_count();
        if count == 0 {
            return false;
        }
        let clamped = index.min(count - 1);
        if clamped != self.current_page {
            self.current_page = clamped;
            true
        } else {
            false
        }
    }

    pub fn rotate_cw(&mut self) {
        self.rotation = self.rotation.cw();
    }

    pub fn rotate_ccw(&mut self) {
        self.rotation = self.rotation.ccw();
    }

    pub fn set_fit_mode(&mut self, mode: FitMode) {
        self.fit_mode = mode;
    }

    pub fn zoom_by(&mut self, factor: f32, viewport_w: f32, viewport_h: f32) {
        let current = self.effective_zoom(viewport_w, viewport_h);
        self.fit_mode = FitMode::Custom;
        self.custom_zoom = (current * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Look up the current page in the LRU cache, promoting a hit to MRU.
    pub fn cached_page(&mut self, target_width: u32) -> Option<&RenderedPage> {
        let key = CacheKey {
            page_index: self.current_page,
            target_width,
            rotation: self.rotation,
        };
        let pos = self.cache.iter().position(|(k, _)| *k == key)?;
        if let Some(entry) = self.cache.remove(pos) {
            self.cache.push_back(entry);
        }
        self.cache.back().map(|(_, p)| p)
    }

    pub fn insert_cached_page(
        &mut self,
        target_width: u32,
        rotation: Rotation,
        page: RenderedPage,
    ) {
        let key = CacheKey {
            page_index: page.page_index,
            target_width,
            rotation,
        };
        if let Some(pos) = self.cache.iter().position(|(k, _)| *k == key)
            && let Some((_, old)) = self.cache.remove(pos)
        {
            self.cache_bytes = self.cache_bytes.saturating_sub(old.byte_len());
        }
        let incoming_bytes = page.byte_len();
        while !self.cache.is_empty()
            && (self.cache.len() >= MAX_CACHED_PAGES
                || self.cache_bytes.saturating_add(incoming_bytes) > MAX_CACHE_BYTES)
        {
            if let Some((_, evicted)) = self.cache.pop_front() {
                self.cache_bytes = self.cache_bytes.saturating_sub(evicted.byte_len());
            }
        }
        self.cache_bytes = self.cache_bytes.saturating_add(incoming_bytes);
        self.cache.push_back((key, page));
    }

    pub fn cache_bytes(&self) -> usize {
        self.cache_bytes
    }

    /// Synchronous render (uses cache, intended for CLI & unit tests).
    pub fn render_current_sync(&mut self, target_width: u32) -> Result<RenderedPage, CoreError> {
        if let Some(hit) = self.cached_page(target_width) {
            return Ok(hit.clone());
        }
        let backend = self
            .backend
            .as_ref()
            .ok_or_else(|| CoreError::Pdf("no document loaded".to_owned()))?;
        let rendered = backend.render_page(self.current_page, target_width, self.rotation)?;
        self.insert_cached_page(target_width, self.rotation, rendered.clone());
        Ok(rendered)
    }

    pub fn search(&mut self, query: &str) -> Result<usize, CoreError> {
        let trimmed = query.trim();
        self.search_query = trimmed.to_owned();
        self.search_matches.clear();
        self.active_match = None;
        if trimmed.is_empty() {
            return Ok(0);
        }
        let Some(ref backend) = self.backend else {
            return Ok(0);
        };
        self.search_matches = backend.search_document(trimmed)?;
        if !self.search_matches.is_empty() {
            self.active_match = Some(0);
            self.current_page = self.search_matches[0].page_index;
        }
        Ok(self.search_matches.len())
    }

    /// Apply asynchronously computed search hits without blocking the UI thread.
    pub fn apply_search_results(&mut self, query: String, hits: Vec<SearchHit>) -> usize {
        self.search_query = query;
        self.search_matches = hits;
        self.active_match = None;
        if !self.search_matches.is_empty() {
            self.active_match = Some(0);
            self.current_page = self.search_matches[0].page_index;
        }
        self.search_matches.len()
    }

    pub fn clear_search(&mut self) {
        self.search_query.clear();
        self.search_matches.clear();
        self.active_match = None;
    }

    /// Highlight rectangles for the current page, already rotated to match the display orientation.
    /// Each tuple is `(rect, is_active_match)`.
    pub fn current_page_highlights(&self) -> Vec<(NormalizedRect, bool)> {
        let mut out = Vec::new();
        for (idx, hit) in self.search_matches.iter().enumerate() {
            if hit.page_index == self.current_page {
                let is_active = self.active_match == Some(idx);
                for &rect in &hit.rects {
                    out.push((rect.rotated(self.rotation), is_active));
                }
            }
        }
        out
    }

    pub fn next_match(&mut self) -> Option<usize> {
        if self.search_matches.is_empty() {
            return None;
        }
        let next = match self.active_match {
            Some(i) => (i + 1) % self.search_matches.len(),
            None => 0,
        };
        self.active_match = Some(next);
        self.current_page = self.search_matches[next].page_index;
        Some(self.current_page)
    }

    pub fn prev_match(&mut self) -> Option<usize> {
        if self.search_matches.is_empty() {
            return None;
        }
        let prev = match self.active_match {
            Some(0) | None => self.search_matches.len() - 1,
            Some(i) => i - 1,
        };
        self.active_match = Some(prev);
        self.current_page = self.search_matches[prev].page_index;
        Some(self.current_page)
    }

    pub fn search_status(&self) -> (usize, Option<usize>) {
        (self.search_matches.len(), self.active_match)
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockPdfBackend {
        pages: Vec<String>,
        render_calls: AtomicUsize,
    }

    impl PdfBackend for MockPdfBackend {
        fn page_count(&self) -> usize {
            self.pages.len()
        }

        fn page_size(&self, page_index: usize) -> Result<PageSize, CoreError> {
            if page_index >= self.pages.len() {
                return Err(CoreError::InvalidPage {
                    index: page_index,
                    page_count: self.pages.len(),
                });
            }
            Ok(PageSize {
                width_pt: 612.0,
                height_pt: 792.0,
            })
        }

        fn metadata(&self) -> DocumentMetadata {
            DocumentMetadata {
                title: Some("Sample Spec".to_owned()),
                author: Some("Klar".to_owned()),
                ..DocumentMetadata::default()
            }
        }

        fn bookmarks(&self) -> Vec<Bookmark> {
            vec![Bookmark {
                title: "Chapter 1".to_owned(),
                page_index: Some(0),
                depth: 0,
            }]
        }

        fn render_page(
            &self,
            page_index: usize,
            target_width: u32,
            _rotation: Rotation,
        ) -> Result<RenderedPage, CoreError> {
            self.render_calls.fetch_add(1, Ordering::Relaxed);
            Ok(RenderedPage {
                page_index,
                width: target_width,
                height: target_width,
                rgba: vec![255; (target_width * target_width * 4) as usize].into(),
            })
        }

        fn extract_page_text(&self, page_index: usize) -> Result<String, CoreError> {
            self.pages
                .get(page_index)
                .cloned()
                .ok_or(CoreError::InvalidPage {
                    index: page_index,
                    page_count: self.pages.len(),
                })
        }
    }

    #[test]
    fn viewer_navigates_caches_and_searches_with_mock_backend() {
        let mock = Arc::new(MockPdfBackend {
            pages: vec![
                "Introduction to Klar PDF".to_owned(),
                "Second page with nothing".to_owned(),
                "Final page mentions Klar again".to_owned(),
            ],
            render_calls: AtomicUsize::new(0),
        });
        let mut viewer = PdfViewer::new();
        viewer.load_backend(Arc::clone(&mock) as Arc<dyn PdfBackend>, None);

        assert_eq!(viewer.page_count(), 3);
        assert_eq!(viewer.current_page(), 0);
        assert!(viewer.next_page());
        assert_eq!(viewer.current_page(), 1);
        assert!(viewer.prev_page());
        assert_eq!(viewer.current_page(), 0);

        // Render twice at same width -> second hits LRU cache
        let _ = viewer.render_current_sync(128).unwrap();
        let _ = viewer.render_current_sync(128).unwrap();
        assert_eq!(mock.render_calls.load(Ordering::Relaxed), 1);

        // Rotation changes cache key and swaps dimensions
        viewer.rotate_cw();
        assert_eq!(viewer.rotation(), Rotation::Deg90);
        let size = viewer.current_page_size().unwrap();
        assert_eq!((size.width_pt, size.height_pt), (792.0, 612.0));

        // Full-document case-insensitive search + next/prev match
        let hits = viewer.search("klar").unwrap();
        assert_eq!(hits, 2);
        assert_eq!(viewer.current_page(), 0);
        assert_eq!(viewer.next_match(), Some(2));
        assert_eq!(viewer.prev_match(), Some(0));
    }

    #[test]
    fn normalized_rect_rotates_accurately() {
        let r = NormalizedRect {
            x0: 0.1,
            y0: 0.2,
            x1: 0.3,
            y1: 0.4,
        };
        let r90 = r.rotated(Rotation::Deg90);
        assert!((r90.x0 - 0.6).abs() < 1e-5);
        assert!((r90.y0 - 0.1).abs() < 1e-5);
        assert!((r90.x1 - 0.8).abs() < 1e-5);
        assert!((r90.y1 - 0.3).abs() < 1e-5);

        let full = r
            .rotated(Rotation::Deg90)
            .rotated(Rotation::Deg90)
            .rotated(Rotation::Deg90)
            .rotated(Rotation::Deg90);
        assert!((full.x0 - r.x0).abs() < 1e-5);
        assert!((full.y0 - r.y0).abs() < 1e-5);
        assert!((full.x1 - r.x1).abs() < 1e-5);
        assert!((full.y1 - r.y1).abs() < 1e-5);
    }

    #[test]
    fn cache_evicts_lru_and_respects_byte_budget() {
        let mock = Arc::new(MockPdfBackend {
            pages: (0..20).map(|i| format!("page {i}")).collect(),
            render_calls: AtomicUsize::new(0),
        });
        let mut viewer = PdfViewer::new();
        viewer.load_backend(Arc::clone(&mock) as Arc<dyn PdfBackend>, None);

        // Fill cache with 12 pages (0..12)
        for p in 0..MAX_CACHED_PAGES {
            viewer.go_to_page(p);
            let _ = viewer.render_current_sync(64).unwrap();
        }
        // Touch page 0 so it becomes MRU (page 1 is now LRU)
        viewer.go_to_page(0);
        let _ = viewer.render_current_sync(64).unwrap();
        let calls_before = mock.render_calls.load(Ordering::Relaxed);
        assert_eq!(calls_before, MAX_CACHED_PAGES);

        // Insert page 12 -> must evict page 1 (LRU), keeping page 0 cached
        viewer.go_to_page(12);
        let _ = viewer.render_current_sync(64).unwrap();
        viewer.go_to_page(0);
        let _ = viewer.render_current_sync(64).unwrap();
        assert_eq!(
            mock.render_calls.load(Ordering::Relaxed),
            MAX_CACHED_PAGES + 1
        );

        // Byte budget: inserting huge pages evicts older entries so cache_bytes stays bounded
        let huge = RenderedPage {
            page_index: 13,
            width: 4096,
            height: 4096,
            rgba: vec![0u8; 64 * 1024 * 1024].into(), // 64 MiB
        };
        viewer.insert_cached_page(4096, Rotation::Deg0, huge.clone());
        let huge2 = RenderedPage {
            page_index: 14,
            ..huge
        };
        viewer.insert_cached_page(4096, Rotation::Deg0, huge2);
        assert!(viewer.cache_bytes() <= MAX_CACHE_BYTES);
    }
}
