//! Google PDFium backend via `pdfium-render` (dynamically loads `pdfium.dll` / `libpdfium.so`).
//!
//! PDFium itself is single-threaded; all PDFium calls are serialized onto a single
//! dedicated background thread via a channel, keeping `PdfiumDocument` 100% `Send + Sync`
//! with zero `unsafe` code and zero per-call library re-binding.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;

use pdfium_render::prelude::*;

use crate::backend::{
    Bookmark, DocumentMetadata, NormalizedRect, PageSize, PdfBackend, RenderedPage, Rotation,
    SearchHit, merge_line_rects,
};
use crate::error::CoreError;

const MAX_RENDER_DIM: u32 = 8192;

type PdfiumJob = Box<dyn FnOnce(&Pdfium) + Send>;

fn run_on_pdfium_thread<T, F>(f: F) -> Result<T, CoreError>
where
    T: Send + 'static,
    F: FnOnce(&Pdfium) -> Result<T, CoreError> + Send + 'static,
{
    static TX: OnceLock<Result<mpsc::Sender<PdfiumJob>, String>> = OnceLock::new();
    let sender = TX.get_or_init(|| {
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let (job_tx, job_rx) = mpsc::channel::<PdfiumJob>();
        thread::Builder::new()
            .name("klar-pdf-pdfium".to_owned())
            .spawn(move || {
                let pdfium = match bind_pdfium_library() {
                    Ok(bindings) => {
                        let _ = init_tx.send(Ok(()));
                        Pdfium::new(bindings)
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };
                while let Ok(job) = job_rx.recv() {
                    job(&pdfium);
                }
            })
            .map_err(|e| format!("failed to spawn PDFium thread: {e}"))?;
        init_rx
            .recv()
            .map_err(|_| "PDFium worker exited during init".to_owned())??;
        Ok(job_tx)
    });

    let tx = match sender {
        Ok(tx) => tx,
        Err(msg) => return Err(CoreError::LibraryNotFound(msg.clone())),
    };

    let (res_tx, res_rx) = mpsc::sync_channel::<Result<T, CoreError>>(1);
    tx.send(Box::new(move |pdfium| {
        let _ = res_tx.send(f(pdfium));
    }))
    .map_err(|_| CoreError::Pdf("PDFium worker thread terminated".to_owned()))?;
    res_rx
        .recv()
        .map_err(|_| CoreError::Pdf("PDFium worker dropped response".to_owned()))?
}

fn candidate_library_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.to_path_buf());
    }
    if let Ok(env_dir) = std::env::var("PDFIUM_DYNAMIC_LIB_PATH") {
        let p = PathBuf::from(env_dir);
        if p.is_file()
            && let Some(parent) = p.parent()
        {
            dirs.push(parent.to_path_buf());
        } else {
            dirs.push(p);
        }
    }
    // Dev convenience: check target/pdfium cache relative to CWD
    if let Ok(cwd) = std::env::current_dir() {
        #[cfg(target_os = "windows")]
        dirs.push(
            cwd.join("target")
                .join("pdfium")
                .join("win-x64")
                .join("bin"),
        );
        #[cfg(target_os = "linux")]
        dirs.push(
            cwd.join("target")
                .join("pdfium")
                .join("linux-x64")
                .join("lib"),
        );
    }
    dirs
}

fn bind_pdfium_library() -> Result<Box<dyn PdfiumLibraryBindings>, String> {
    for dir in candidate_library_dirs() {
        let path = Pdfium::pdfium_platform_library_name_at_path(&dir);
        if path.is_file()
            && let Ok(bindings) = Pdfium::bind_to_library(&path)
        {
            crate::diag::info(&format!("loaded PDFium library from {}", path.display()));
            return Ok(bindings);
        }
    }
    Pdfium::bind_to_system_library().map_err(|e| {
        format!(
            "Could not load pdfium library next to executable or in system paths ({e}). Run `just fetch-pdfium-win` / `just fetch-pdfium-linux`."
        )
    })
}

fn map_pdfium_err(err: PdfiumError) -> CoreError {
    if matches!(
        err,
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)
    ) {
        CoreError::PasswordRequired
    } else {
        CoreError::Pdf(err.to_string())
    }
}

/// Thread-safe handle to an opened PDFium document.
pub struct PdfiumDocument {
    bytes: Arc<Vec<u8>>,
    password: Option<String>,
    page_sizes: Vec<PageSize>,
    metadata: DocumentMetadata,
    bookmarks: Vec<Bookmark>,
}

impl PdfiumDocument {
    pub fn open_file(path: &Path, password: Option<&str>) -> Result<Self, CoreError> {
        let bytes = std::fs::read(path)?;
        Self::from_bytes(bytes, password)
    }

    pub fn from_bytes(bytes: Vec<u8>, password: Option<&str>) -> Result<Self, CoreError> {
        let shared_bytes = Arc::new(bytes);
        let pw = password.map(str::to_owned);

        let b_clone = Arc::clone(&shared_bytes);
        let pw_clone = pw.clone();
        let (page_sizes, metadata, bookmarks) = run_on_pdfium_thread(move |pdfium| {
            let doc = pdfium
                .load_pdf_from_byte_slice(&b_clone, pw_clone.as_deref())
                .map_err(map_pdfium_err)?;

            let page_count = doc.pages().len() as usize;
            let mut page_sizes = Vec::with_capacity(page_count);
            for i in 0..page_count {
                let page = doc
                    .pages()
                    .get(i as u16)
                    .map_err(|e| CoreError::Pdf(e.to_string()))?;
                page_sizes.push(PageSize {
                    width_pt: page.width().value,
                    height_pt: page.height().value,
                });
            }

            let meta_tags = doc.metadata();
            let get_tag = |tag: PdfDocumentMetadataTagType| -> Option<String> {
                meta_tags
                    .get(tag)
                    .map(|t| t.value().trim().to_owned())
                    .filter(|s| !s.is_empty())
            };
            let metadata = DocumentMetadata {
                title: get_tag(PdfDocumentMetadataTagType::Title),
                author: get_tag(PdfDocumentMetadataTagType::Author),
                subject: get_tag(PdfDocumentMetadataTagType::Subject),
                creator: get_tag(PdfDocumentMetadataTagType::Creator),
            };

            let mut bookmarks = Vec::new();
            collect_bookmarks(doc.bookmarks().root(), 0, &mut bookmarks);
            Ok((page_sizes, metadata, bookmarks))
        })?;

        Ok(Self {
            bytes: shared_bytes,
            password: pw,
            page_sizes,
            metadata,
            bookmarks,
        })
    }
}

fn collect_bookmarks(first: Option<PdfBookmark<'_>>, depth: usize, out: &mut Vec<Bookmark>) {
    let mut current = first;
    while let Some(bm) = current {
        if let Some(title) = bm.title().filter(|t| !t.trim().is_empty()) {
            let page_index = bm
                .destination()
                .and_then(|d| d.page_index().ok())
                .map(|idx| idx as usize);
            out.push(Bookmark {
                title,
                page_index,
                depth,
            });
        }
        if depth < 8 {
            collect_bookmarks(bm.first_child(), depth + 1, out);
        }
        current = bm.next_sibling();
    }
}

fn to_pdfium_rotation(rotation: Rotation) -> PdfPageRenderRotation {
    match rotation {
        Rotation::Deg0 => PdfPageRenderRotation::None,
        Rotation::Deg90 => PdfPageRenderRotation::Degrees90,
        Rotation::Deg180 => PdfPageRenderRotation::Degrees180,
        Rotation::Deg270 => PdfPageRenderRotation::Degrees270,
    }
}

impl PdfBackend for PdfiumDocument {
    fn page_count(&self) -> usize {
        self.page_sizes.len()
    }

    fn page_size(&self, page_index: usize) -> Result<PageSize, CoreError> {
        self.page_sizes
            .get(page_index)
            .copied()
            .ok_or(CoreError::InvalidPage {
                index: page_index,
                page_count: self.page_sizes.len(),
            })
    }

    fn metadata(&self) -> DocumentMetadata {
        self.metadata.clone()
    }

    fn bookmarks(&self) -> Vec<Bookmark> {
        self.bookmarks.clone()
    }

    fn render_page(
        &self,
        page_index: usize,
        target_width: u32,
        rotation: Rotation,
    ) -> Result<RenderedPage, CoreError> {
        if page_index >= self.page_sizes.len() {
            return Err(CoreError::InvalidPage {
                index: page_index,
                page_count: self.page_sizes.len(),
            });
        }
        let bytes = Arc::clone(&self.bytes);
        let password = self.password.clone();
        run_on_pdfium_thread(move |pdfium| {
            let doc = pdfium
                .load_pdf_from_byte_slice(&bytes, password.as_deref())
                .map_err(map_pdfium_err)?;
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|e| CoreError::Pdf(e.to_string()))?;

            let width = target_width.clamp(64, MAX_RENDER_DIM) as i32;
            let cfg = PdfRenderConfig::new()
                .set_target_width(width)
                .set_maximum_height(MAX_RENDER_DIM as i32)
                .rotate(to_pdfium_rotation(rotation), true)
                .use_lcd_text_rendering(true)
                .render_form_data(true)
                .render_annotations(true);

            let bitmap = page
                .render_with_config(&cfg)
                .map_err(|e| CoreError::Pdf(e.to_string()))?;
            let w = bitmap.width() as u32;
            let h = bitmap.height() as u32;
            let rgba = bitmap.as_rgba_bytes().to_vec();
            Ok(RenderedPage {
                page_index,
                width: w,
                height: h,
                rgba,
            })
        })
    }

    fn extract_page_text(&self, page_index: usize) -> Result<String, CoreError> {
        if page_index >= self.page_sizes.len() {
            return Err(CoreError::InvalidPage {
                index: page_index,
                page_count: self.page_sizes.len(),
            });
        }
        let bytes = Arc::clone(&self.bytes);
        let password = self.password.clone();
        run_on_pdfium_thread(move |pdfium| {
            let doc = pdfium
                .load_pdf_from_byte_slice(&bytes, password.as_deref())
                .map_err(map_pdfium_err)?;
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|e| CoreError::Pdf(e.to_string()))?;
            let text = page
                .text()
                .map_err(|e| CoreError::Pdf(e.to_string()))?
                .all();
            Ok(text)
        })
    }

    fn search_document(&self, query: &str) -> Result<Vec<SearchHit>, CoreError> {
        let trimmed = query.trim().to_owned();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let bytes = Arc::clone(&self.bytes);
        let password = self.password.clone();
        let page_count = self.page_sizes.len();
        run_on_pdfium_thread(move |pdfium| {
            let doc = pdfium
                .load_pdf_from_byte_slice(&bytes, password.as_deref())
                .map_err(map_pdfium_err)?;
            let options = PdfSearchOptions::new();
            let mut hits = Vec::new();
            for page_index in 0..page_count {
                let Ok(page) = doc.pages().get(page_index as u16) else {
                    continue;
                };
                let bounds = page
                    .boundaries()
                    .crop()
                    .or_else(|_| page.boundaries().media())
                    .map(|b| b.bounds)
                    .unwrap_or_else(|_| {
                        PdfRect::new_from_values(0.0, 0.0, page.height().value, page.width().value)
                    });
                let origin_x = bounds.left().value;
                let origin_y = bounds.bottom().value;
                let page_w = (bounds.right().value - origin_x).max(1.0);
                let page_h = (bounds.top().value - origin_y).max(1.0);

                let Ok(text) = page.text() else {
                    continue;
                };
                let Ok(search) = text.search(&trimmed, &options) else {
                    continue;
                };
                for segments in search.iter(PdfSearchDirection::SearchForward) {
                    let mut rects = Vec::new();
                    for seg in segments.iter() {
                        let b = seg.bounds();
                        let x0 = ((b.left().value - origin_x) / page_w).clamp(0.0, 1.0);
                        let x1 = ((b.right().value - origin_x) / page_w).clamp(0.0, 1.0);
                        let y0 = (1.0 - (b.top().value - origin_y) / page_h).clamp(0.0, 1.0);
                        let y1 = (1.0 - (b.bottom().value - origin_y) / page_h).clamp(0.0, 1.0);
                        if x1 > x0 && y1 > y0 {
                            rects.push(NormalizedRect { x0, y0, x1, y1 });
                        }
                    }
                    hits.push(SearchHit {
                        page_index,
                        rects: merge_line_rects(rects),
                    });
                }
            }
            Ok(hits)
        })
    }
}
