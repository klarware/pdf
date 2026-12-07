use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::event::{self, Event};
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::mouse::{self, ScrollDelta};
use iced::widget::canvas::{self, Canvas};
use iced::widget::image as iced_image;
use iced::widget::scrollable::{Direction, RelativeOffset, Scrollbar};
use iced::widget::{
    button, center, checkbox, column, container, horizontal_rule, horizontal_space, opaque, row,
    scrollable, stack, text, text_input, vertical_rule,
};
use iced::{
    Alignment, Background, Border, Color, Element, Length, Point, Rectangle, Size, Subscription,
    Task, Theme, window,
};
use klar_pdf_core::{
    CoreError, FitMode, KeyringPasswordStore, NormalizedRect, PasswordStore, PdfBackend, PdfViewer,
    PdfiumDocument, RenderedPage, Rotation, SearchHit, document_key_for_bytes,
};

const ICON_RGBA_64: &[u8] = include_bytes!("../assets/klar-pdf-64.rgba");

// Shared Klarware dark palette
const BG_SIDEBAR: Color = Color::from_rgb(0.137, 0.141, 0.157); // #232428
const BG_CHROME: Color = Color::from_rgb(0.149, 0.153, 0.169); // #26272B
const BG_CANVAS: Color = Color::from_rgb(0.102, 0.106, 0.118); // #1A1B1E
const BG_HOVER: Color = Color::from_rgb(0.235, 0.251, 0.286); // #3C4049
const BG_SELECTED: Color = Color::from_rgb(0.180, 0.357, 0.600); // #2E5B99
const BORDER_SUBTLE: Color = Color::from_rgb(0.220, 0.231, 0.255); // #383B41
const FG_TEXT: Color = Color::from_rgb(0.902, 0.906, 0.918); // #E6E7EA
const FG_MUTED: Color = Color::from_rgb(0.600, 0.620, 0.667); // #999EAA
const FG_ERROR: Color = Color::from_rgb(0.941, 0.431, 0.431); // #F06E6E
const BG_MODAL: Color = Color::from_rgb(0.169, 0.176, 0.192); // #2B2D31
const BG_BACKDROP: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.55);

#[derive(Debug, Clone)]
pub struct GuiConfig {
    pub initial_file: Option<PathBuf>,
    pub initial_password: Option<String>,
}

#[derive(Clone)]
struct BackendHandle(Arc<dyn PdfBackend>);

impl std::fmt::Debug for BackendHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackendHandle")
            .field("pages", &self.0.page_count())
            .finish()
    }
}

#[derive(Debug, Clone)]
enum OpenFailure {
    PasswordRequired,
    Other(String),
}

struct PasswordPrompt {
    path: PathBuf,
    input: String,
    remember: bool,
    error: Option<String>,
    submitting: bool,
}

#[derive(Debug, Clone)]
enum Message {
    OpenDialog,
    OpenDialogResult(Option<PathBuf>),
    OpenPath(PathBuf),
    DocumentLoaded {
        req_id: u64,
        path: PathBuf,
        doc_key: Option<String>,
        attempted_password: bool,
        has_saved_password: bool,
        result: Result<BackendHandle, OpenFailure>,
    },
    PasswordInputChanged(String),
    PasswordRememberToggled(bool),
    PasswordSubmit,
    PasswordCancel,
    ForgetSavedPassword,
    PageRendered {
        req_id: u64,
        target_width: u32,
        rotation: Rotation,
        result: Result<RenderedPage, String>,
    },
    PrevPage,
    NextPage,
    PageInputChanged(String),
    PageInputSubmit,
    GoToPage(usize),
    ZoomIn,
    ZoomOut,
    SetFit(FitMode),
    RotateCw,
    RotateCcw,
    ToggleOutline,
    OpenSearch,
    ToggleSearch,
    SearchInputChanged(String),
    SearchSubmit,
    SearchCompleted {
        req_id: u64,
        query: String,
        result: Result<Vec<SearchHit>, String>,
    },
    NextMatch,
    PrevMatch,
    ViewportResized(Size),
    ScaleFactorChanged(f32),
    WindowUnfocused,
    PageScrolled(scrollable::Viewport),
    CursorMoved(Point),
    ModifiersChanged(Modifiers),
    WheelScrolled(ScrollDelta),
    KeyEvent {
        key: Key,
        modified_key: Key,
        modifiers: Modifiers,
        captured: bool,
    },
    ExitApp,
}

const WHEEL_PAGE_FLIP_DEBOUNCE: Duration = Duration::from_millis(160);
const SCROLL_EDGE_SETTLE: Duration = Duration::from_millis(250);

struct GuiApp {
    viewer: PdfViewer,
    password_store: Arc<dyn PasswordStore>,
    current_doc_key: Option<String>,
    has_saved_password: bool,
    current_handle: Option<(u32, u32, iced_image::Handle)>,
    viewport_size: Size,
    scale_factor: f32,
    page_scroll_id: scrollable::Id,
    password_input_id: text_input::Id,
    search_input_id: text_input::Id,
    password_prompt: Option<PasswordPrompt>,
    scroll_viewport: Option<scrollable::Viewport>,
    last_scroll_y: f32,
    last_scroll_move: Option<Instant>,
    cursor_pos: Point,
    modifiers: Modifiers,
    last_wheel_flip: Option<Instant>,
    show_outline: bool,
    show_search: bool,
    page_input: String,
    search_input: String,
    load_gen: u64,
    render_gen: u64,
    search_gen: u64,
    rendering: bool,
    status_msg: String,
}

impl GuiApp {
    fn new(cfg: GuiConfig) -> (Self, Task<Message>) {
        Self::new_with_store(cfg, Arc::new(KeyringPasswordStore::new()))
    }

    fn new_with_store(
        cfg: GuiConfig,
        password_store: Arc<dyn PasswordStore>,
    ) -> (Self, Task<Message>) {
        let mut app = Self {
            viewer: PdfViewer::new(),
            password_store,
            current_doc_key: None,
            has_saved_password: false,
            current_handle: None,
            viewport_size: Size::new(1120.0, 800.0),
            scale_factor: 1.5,
            page_scroll_id: scrollable::Id::unique(),
            password_input_id: text_input::Id::unique(),
            search_input_id: text_input::Id::unique(),
            password_prompt: None,
            scroll_viewport: None,
            last_scroll_y: 0.0,
            last_scroll_move: None,
            cursor_pos: Point::ORIGIN,
            modifiers: Modifiers::empty(),
            last_wheel_flip: None,
            show_outline: false,
            show_search: false,
            page_input: String::new(),
            search_input: String::new(),
            load_gen: 0,
            render_gen: 0,
            search_gen: 0,
            rendering: false,
            status_msg: "Drop a PDF file or press Ctrl+O to open".to_owned(),
        };
        let scale_task = window::get_oldest()
            .and_then(window::get_scale_factor)
            .map(Message::ScaleFactorChanged);
        let open_task = if let Some(path) = cfg.initial_file {
            app.spawn_open_path_with_password(path, cfg.initial_password, false)
        } else {
            Task::none()
        };
        (app, Task::batch([scale_task, open_task]))
    }

    fn content_viewport(&self) -> (f32, f32) {
        let sidebar_w = if self.show_outline { 240.0 } else { 0.0 };
        let chrome_h = if self.show_search { 104.0 } else { 64.0 };
        (
            (self.viewport_size.width - sidebar_w).max(200.0),
            (self.viewport_size.height - chrome_h).max(200.0),
        )
    }

    fn current_display_size(&self, rendered_w: u32, rendered_h: u32) -> (f32, f32) {
        let (vw, vh) = self.content_viewport();
        if let Some(sz) = self.viewer.current_page_size() {
            let zoom = self.viewer.effective_zoom(vw, vh);
            let w = (sz.width_pt * (96.0 / 72.0) * zoom).max(16.0);
            let h = (sz.height_pt * (96.0 / 72.0) * zoom).max(16.0);
            (w, h)
        } else {
            let sf = self.scale_factor.max(1.0);
            (
                (rendered_w as f32 / sf).max(16.0),
                (rendered_h as f32 / sf).max(16.0),
            )
        }
    }

    fn spawn_open_path(&mut self, path: PathBuf) -> Task<Message> {
        self.password_prompt = None;
        self.spawn_open_path_with_password(path, None, false)
    }

    fn spawn_open_path_with_password(
        &mut self,
        path: PathBuf,
        password: Option<String>,
        remember: bool,
    ) -> Task<Message> {
        self.load_gen = self.load_gen.wrapping_add(1);
        let req_id = self.load_gen;
        let attempted_password = password.is_some();
        self.status_msg = format!("Opening {}...", path.display());
        let p = path.clone();
        let store = Arc::clone(&self.password_store);
        Task::perform(
            async move {
                let join = tokio::task::spawn_blocking(move || {
                    let bytes = match std::fs::read(&p) {
                        Ok(b) => b,
                        Err(e) => {
                            return (
                                p,
                                None,
                                false,
                                Err(OpenFailure::Other(format!("I/O error: {e}"))),
                            );
                        }
                    };
                    let doc_key = Some(document_key_for_bytes(&bytes));
                    let mut has_saved_password = false;
                    let res = match PdfiumDocument::from_bytes(bytes.clone(), password.as_deref()) {
                        Ok(doc) => {
                            if remember
                                && let (Some(key), Some(pw)) =
                                    (doc_key.as_deref(), password.as_deref())
                            {
                                match store.set(key, pw) {
                                    Ok(()) => has_saved_password = true,
                                    Err(e) => klar_pdf_core::diag::error(&format!(
                                        "failed to save password in keyring: {e}"
                                    )),
                                }
                            }
                            Ok(BackendHandle(Arc::new(doc)))
                        }
                        Err(CoreError::PasswordRequired) if password.is_none() => {
                            if let Some(key) = doc_key.as_deref()
                                && let Some(saved) = store.get(key)
                            {
                                match PdfiumDocument::from_bytes(bytes, Some(&saved)) {
                                    Ok(doc) => {
                                        has_saved_password = true;
                                        Ok(BackendHandle(Arc::new(doc)))
                                    }
                                    Err(CoreError::PasswordRequired) => {
                                        let _ = store.delete(key);
                                        Err(OpenFailure::PasswordRequired)
                                    }
                                    Err(e) => Err(OpenFailure::Other(e.to_string())),
                                }
                            } else {
                                Err(OpenFailure::PasswordRequired)
                            }
                        }
                        Err(CoreError::PasswordRequired) => Err(OpenFailure::PasswordRequired),
                        Err(e) => Err(OpenFailure::Other(e.to_string())),
                    };
                    (p, doc_key, has_saved_password, res)
                })
                .await;
                match join {
                    Ok(tuple) => tuple,
                    Err(e) => (
                        path,
                        None,
                        false,
                        Err(OpenFailure::Other(format!("open task failed: {e}"))),
                    ),
                }
            },
            move |(path, doc_key, has_saved_password, result)| Message::DocumentLoaded {
                req_id,
                path,
                doc_key,
                attempted_password,
                has_saved_password,
                result,
            },
        )
    }

    fn request_render_current(&mut self) -> Task<Message> {
        let Some(backend) = self.viewer.backend() else {
            return Task::none();
        };
        let (vw, vh) = self.content_viewport();
        let target_width = self.viewer.target_render_width(vw, vh, self.scale_factor);
        let rotation = self.viewer.rotation();
        let page_index = self.viewer.current_page();

        if let Some(hit) = self.viewer.cached_page(target_width) {
            let handle = iced_image::Handle::from_rgba(hit.width, hit.height, hit.rgba.to_vec());
            self.current_handle = Some((hit.width, hit.height, handle));
            self.rendering = false;
            return Task::none();
        }

        self.render_gen = self.render_gen.wrapping_add(1);
        let req_id = self.render_gen;
        self.rendering = true;
        Task::perform(
            async move {
                match tokio::task::spawn_blocking(move || {
                    backend
                        .render_page(page_index, target_width, rotation)
                        .map_err(|e| e.to_string())
                })
                .await
                {
                    Ok(res) => res,
                    Err(e) => Err(format!("render task failed: {e}")),
                }
            },
            move |result| Message::PageRendered {
                req_id,
                target_width,
                rotation,
                result,
            },
        )
    }

    fn sync_page_input(&mut self) {
        if self.viewer.page_count() > 0 {
            self.page_input = (self.viewer.current_page() + 1).to_string();
        } else {
            self.page_input.clear();
        }
    }

    fn active_match_scroll_offset(&self) -> RelativeOffset {
        if let Some((rect, _)) = self
            .viewer
            .current_page_highlights()
            .into_iter()
            .find(|(_, is_active)| *is_active)
        {
            RelativeOffset {
                x: 0.0,
                y: (rect.y0 - 0.15).clamp(0.0, 1.0),
            }
        } else {
            RelativeOffset::START
        }
    }

    fn title(&self) -> String {
        if let Some(path) = self.viewer.path()
            && let Some(name) = path.file_name()
        {
            return format!("{} — Klar PDF", name.to_string_lossy());
        }
        if let Some(title) = self.viewer.metadata().title {
            return format!("{title} — Klar PDF");
        }
        "Klar PDF".to_owned()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenDialog => {
                return Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .add_filter("PDF Documents", &["pdf"])
                            .pick_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    Message::OpenDialogResult,
                );
            }
            Message::OpenDialogResult(picked) => {
                if let Some(path) = picked {
                    return self.spawn_open_path(path);
                }
            }
            Message::OpenPath(path) => {
                return self.spawn_open_path(path);
            }
            Message::DocumentLoaded {
                req_id,
                path,
                doc_key,
                attempted_password,
                has_saved_password,
                result,
            } => {
                if req_id != self.load_gen {
                    return Task::none();
                }
                match result {
                    Ok(BackendHandle(backend)) => {
                        let count = backend.page_count();
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "<unnamed>".to_owned());
                        klar_pdf_core::diag::info(&format!("opened {name} ({count} page(s))"));
                        self.password_prompt = None;
                        self.current_doc_key = doc_key;
                        self.has_saved_password = has_saved_password;
                        self.search_gen = self.search_gen.wrapping_add(1);
                        self.viewer.load_backend(backend, Some(path));
                        self.current_handle = None;
                        self.scroll_viewport = None;
                        self.show_outline = false;
                        self.sync_page_input();
                        self.status_msg = format!("{count} page(s)");
                        return Task::batch([
                            self.request_render_current(),
                            scrollable::snap_to(self.page_scroll_id.clone(), RelativeOffset::START),
                        ]);
                    }
                    Err(OpenFailure::PasswordRequired) => {
                        let remember = self.password_prompt.as_ref().is_some_and(|p| p.remember);
                        let error = if attempted_password {
                            Some("Incorrect password. Please try again.".to_owned())
                        } else {
                            None
                        };
                        self.password_prompt = Some(PasswordPrompt {
                            path,
                            input: String::new(),
                            remember,
                            error,
                            submitting: false,
                        });
                        self.status_msg = "Password required".to_owned();
                        return text_input::focus(self.password_input_id.clone());
                    }
                    Err(OpenFailure::Other(e)) => {
                        self.password_prompt = None;
                        klar_pdf_core::diag::error(&format!("open failed: {e}"));
                        self.status_msg = format!("Open error: {e}");
                    }
                }
            }
            Message::PasswordInputChanged(s) => {
                if let Some(ref mut prompt) = self.password_prompt {
                    prompt.input = s;
                    prompt.error = None;
                }
            }
            Message::PasswordRememberToggled(checked) => {
                if let Some(ref mut prompt) = self.password_prompt {
                    prompt.remember = checked;
                }
            }
            Message::PasswordSubmit => {
                if let Some(ref mut prompt) = self.password_prompt {
                    if prompt.submitting {
                        return Task::none();
                    }
                    prompt.submitting = true;
                    prompt.error = None;
                    let path = prompt.path.clone();
                    let password = prompt.input.clone();
                    let remember = prompt.remember;
                    return self.spawn_open_path_with_password(path, Some(password), remember);
                }
            }
            Message::PasswordCancel => {
                self.password_prompt = None;
                self.load_gen = self.load_gen.wrapping_add(1);
                self.status_msg = "Password entry cancelled".to_owned();
            }
            Message::ForgetSavedPassword => {
                if let Some(ref key) = self.current_doc_key {
                    match self.password_store.delete(key) {
                        Ok(()) => {
                            self.has_saved_password = false;
                            self.status_msg = "Saved password removed".to_owned();
                        }
                        Err(e) => {
                            self.status_msg = format!("Keyring error: {e}");
                        }
                    }
                }
            }
            Message::PageRendered {
                req_id,
                target_width,
                rotation,
                result,
            } => {
                if req_id != self.render_gen {
                    return Task::none();
                }
                self.rendering = false;
                match result {
                    Ok(page) => {
                        let prev_dims = self.current_handle.as_ref().map(|(w, h, _)| (*w, *h));
                        if prev_dims != Some((page.width, page.height)) {
                            self.scroll_viewport = None;
                        }
                        let handle = iced_image::Handle::from_rgba(
                            page.width,
                            page.height,
                            page.rgba.to_vec(),
                        );
                        self.current_handle = Some((page.width, page.height, handle));
                        self.viewer.insert_cached_page(target_width, rotation, page);
                    }
                    Err(e) => {
                        klar_pdf_core::diag::error(&format!("render failed: {e}"));
                        self.status_msg = format!("Render error: {e}");
                    }
                }
            }
            Message::PrevPage => {
                if self.viewer.prev_page() {
                    self.sync_page_input();
                    self.scroll_viewport = None;
                    return Task::batch([
                        self.request_render_current(),
                        scrollable::snap_to(self.page_scroll_id.clone(), RelativeOffset::START),
                    ]);
                }
            }
            Message::NextPage => {
                if self.viewer.next_page() {
                    self.sync_page_input();
                    self.scroll_viewport = None;
                    return Task::batch([
                        self.request_render_current(),
                        scrollable::snap_to(self.page_scroll_id.clone(), RelativeOffset::START),
                    ]);
                }
            }
            Message::PageInputChanged(s) => {
                self.page_input = s;
            }
            Message::PageInputSubmit => {
                if let Ok(one_based) = self.page_input.trim().parse::<usize>()
                    && one_based >= 1
                    && self.viewer.go_to_page(one_based - 1)
                {
                    self.sync_page_input();
                    self.scroll_viewport = None;
                    return Task::batch([
                        self.request_render_current(),
                        scrollable::snap_to(self.page_scroll_id.clone(), RelativeOffset::START),
                    ]);
                }
                self.sync_page_input();
            }
            Message::GoToPage(idx) => {
                if self.viewer.go_to_page(idx) {
                    self.sync_page_input();
                    self.scroll_viewport = None;
                    return Task::batch([
                        self.request_render_current(),
                        scrollable::snap_to(self.page_scroll_id.clone(), RelativeOffset::START),
                    ]);
                }
            }
            Message::ZoomIn => {
                let (vw, vh) = self.content_viewport();
                self.viewer.zoom_by(1.25, vw, vh);
                self.scroll_viewport = None;
                return self.request_render_current();
            }
            Message::ZoomOut => {
                let (vw, vh) = self.content_viewport();
                self.viewer.zoom_by(0.80, vw, vh);
                self.scroll_viewport = None;
                return self.request_render_current();
            }
            Message::SetFit(mode) => {
                self.viewer.set_fit_mode(mode);
                self.scroll_viewport = None;
                return self.request_render_current();
            }
            Message::RotateCw => {
                self.viewer.rotate_cw();
                self.scroll_viewport = None;
                return self.request_render_current();
            }
            Message::RotateCcw => {
                self.viewer.rotate_ccw();
                self.scroll_viewport = None;
                return self.request_render_current();
            }
            Message::ToggleOutline => {
                self.show_outline = !self.show_outline;
                self.scroll_viewport = None;
                if self.viewer.fit_mode() != FitMode::Custom {
                    return self.request_render_current();
                }
            }
            Message::OpenSearch => {
                self.show_search = true;
                return Task::batch([
                    text_input::focus(self.search_input_id.clone()),
                    text_input::select_all(self.search_input_id.clone()),
                ]);
            }
            Message::ToggleSearch => {
                self.show_search = !self.show_search;
                if self.show_search {
                    return Task::batch([
                        text_input::focus(self.search_input_id.clone()),
                        text_input::select_all(self.search_input_id.clone()),
                    ]);
                }
                self.viewer.clear_search();
            }
            Message::SearchInputChanged(s) => {
                self.search_input = s;
            }
            Message::SearchSubmit => {
                let trimmed = self.search_input.trim().to_owned();
                if trimmed.is_empty() {
                    self.search_gen = self.search_gen.wrapping_add(1);
                    self.viewer.clear_search();
                    self.status_msg.clear();
                    return Task::none();
                }
                let (existing_total, _) = self.viewer.search_status();
                if trimmed == self.viewer.search_query() && existing_total > 0 {
                    return if self.modifiers.shift() {
                        self.update(Message::PrevMatch)
                    } else {
                        self.update(Message::NextMatch)
                    };
                }
                let Some(backend) = self.viewer.backend() else {
                    return Task::none();
                };
                self.search_gen = self.search_gen.wrapping_add(1);
                let req_id = self.search_gen;
                self.status_msg = format!("Searching for '{trimmed}'...");
                let q = trimmed.clone();
                return Task::perform(
                    async move {
                        let res = match tokio::task::spawn_blocking(move || {
                            backend.search_document(&q).map_err(|e| e.to_string())
                        })
                        .await
                        {
                            Ok(r) => r,
                            Err(e) => Err(format!("search task failed: {e}")),
                        };
                        (trimmed, res)
                    },
                    move |(query, result)| Message::SearchCompleted {
                        req_id,
                        query,
                        result,
                    },
                );
            }
            Message::SearchCompleted {
                req_id,
                query,
                result,
            } => {
                if req_id != self.search_gen {
                    return Task::none();
                }
                match result {
                    Ok(hits) => {
                        let count = self.viewer.apply_search_results(query.clone(), hits);
                        self.sync_page_input();
                        self.status_msg = if count == 0 {
                            format!("No matches for '{query}'")
                        } else {
                            format!("Match 1 / {count}")
                        };
                        if count > 0 {
                            self.scroll_viewport = None;
                            return Task::batch([
                                self.request_render_current(),
                                scrollable::snap_to(
                                    self.page_scroll_id.clone(),
                                    self.active_match_scroll_offset(),
                                ),
                            ]);
                        }
                    }
                    Err(e) => {
                        self.status_msg = format!("Search error: {e}");
                    }
                }
            }
            Message::NextMatch => {
                if self.viewer.next_match().is_some() {
                    let (total, active) = self.viewer.search_status();
                    self.status_msg = format!("Match {} / {total}", active.map_or(0, |i| i + 1));
                    self.sync_page_input();
                    self.scroll_viewport = None;
                    return Task::batch([
                        self.request_render_current(),
                        scrollable::snap_to(
                            self.page_scroll_id.clone(),
                            self.active_match_scroll_offset(),
                        ),
                    ]);
                }
            }
            Message::PrevMatch => {
                if self.viewer.prev_match().is_some() {
                    let (total, active) = self.viewer.search_status();
                    self.status_msg = format!("Match {} / {total}", active.map_or(0, |i| i + 1));
                    self.sync_page_input();
                    self.scroll_viewport = None;
                    return Task::batch([
                        self.request_render_current(),
                        scrollable::snap_to(
                            self.page_scroll_id.clone(),
                            self.active_match_scroll_offset(),
                        ),
                    ]);
                }
            }
            Message::ViewportResized(size) => {
                if size.width > 0.0 && size.height > 0.0 {
                    self.viewport_size = size;
                    self.scroll_viewport = None;
                    let scale_task = window::get_oldest()
                        .and_then(window::get_scale_factor)
                        .map(Message::ScaleFactorChanged);
                    if self.viewer.fit_mode() != FitMode::Custom && self.viewer.page_count() > 0 {
                        return Task::batch([scale_task, self.request_render_current()]);
                    }
                    return scale_task;
                }
            }
            Message::ScaleFactorChanged(sf) => {
                if sf.is_finite() && sf > 0.0 && (sf - self.scale_factor).abs() > 0.01 {
                    self.scale_factor = sf;
                    if self.viewer.page_count() > 0 {
                        return self.request_render_current();
                    }
                }
            }
            Message::WindowUnfocused => {
                self.modifiers = Modifiers::empty();
            }
            Message::PageScrolled(vp) => {
                let rel_y = vp.relative_offset().y;
                if (rel_y - self.last_scroll_y).abs() > 0.002 {
                    self.last_scroll_y = rel_y;
                    self.last_scroll_move = Some(Instant::now());
                }
                self.scroll_viewport = Some(vp);
            }
            Message::CursorMoved(pos) => {
                self.cursor_pos = pos;
            }
            Message::ModifiersChanged(m) => {
                self.modifiers = m;
            }
            Message::WheelScrolled(delta) => {
                if self.password_prompt.is_some() || self.viewer.page_count() == 0 {
                    return Task::none();
                }
                // Ignore wheel events over the outline sidebar so sidebar scrolling doesn't flip pages.
                if self.show_outline && self.cursor_pos.x < 242.0 {
                    return Task::none();
                }
                let dy = match delta {
                    ScrollDelta::Lines { y, .. } => y,
                    ScrollDelta::Pixels { y, .. } => y / 30.0,
                };
                if dy.abs() < 0.05 {
                    return Task::none();
                }
                if self.modifiers.command() {
                    return if dy > 0.0 {
                        self.update(Message::ZoomIn)
                    } else {
                        self.update(Message::ZoomOut)
                    };
                }
                let (overflows_y, at_top, at_bottom) = match self.scroll_viewport {
                    Some(vp) => {
                        let overflows = vp.content_bounds().height > vp.bounds().height + 4.0;
                        let rel_y = vp.relative_offset().y;
                        (overflows, rel_y <= 0.01, rel_y >= 0.99)
                    }
                    None => {
                        let (_vw, vh) = self.content_viewport();
                        let expected_h = self
                            .current_handle
                            .as_ref()
                            .map_or(0.0, |(w, h, _)| self.current_display_size(*w, *h).1 + 32.0);
                        let overflows = expected_h > vh + 4.0;
                        (overflows, true, !overflows)
                    }
                };
                let want_next = dy < 0.0 && (!overflows_y || at_bottom);
                let want_prev = dy > 0.0 && (!overflows_y || at_top);
                if want_next || want_prev {
                    let now = Instant::now();
                    // When zoomed in / taller than viewport, require a brief pause at the edge
                    // before flipping pages so momentum scrolling doesn't overshoot.
                    if overflows_y
                        && let Some(moved) = self.last_scroll_move
                        && now.duration_since(moved) < SCROLL_EDGE_SETTLE
                    {
                        return Task::none();
                    }
                    if let Some(prev) = self.last_wheel_flip
                        && now.duration_since(prev) < WHEEL_PAGE_FLIP_DEBOUNCE
                    {
                        return Task::none();
                    }
                    self.last_wheel_flip = Some(now);
                    if want_next {
                        return self.update(Message::NextPage);
                    }
                    if self.viewer.prev_page() {
                        self.sync_page_input();
                        self.scroll_viewport = None;
                        self.last_scroll_y = 1.0;
                        return Task::batch([
                            self.request_render_current(),
                            scrollable::snap_to(self.page_scroll_id.clone(), RelativeOffset::END),
                        ]);
                    }
                }
            }
            Message::KeyEvent {
                key,
                modified_key,
                modifiers,
                captured,
            } => {
                if self.password_prompt.is_some() {
                    if matches!(key, Key::Named(Named::Escape)) {
                        return self.update(Message::PasswordCancel);
                    }
                    return Task::none();
                }
                let cmd = modifiers.command();
                let is_char = |target: char| -> bool {
                    let check = |k: &Key| -> bool {
                        let Key::Character(s) = k else {
                            return false;
                        };
                        let mut chars = s.chars();
                        let Some(ch) = chars.next() else {
                            return false;
                        };
                        if chars.next().is_some() {
                            return false;
                        }
                        let norm = if ('\x01'..='\x1a').contains(&ch) {
                            ((ch as u8) - 1 + b'a') as char
                        } else {
                            ch.to_ascii_lowercase()
                        };
                        norm == target
                    };
                    check(&key) || check(&modified_key)
                };

                if cmd {
                    if is_char('o') {
                        return self.update(Message::OpenDialog);
                    }
                    if is_char('f') {
                        return self.update(Message::OpenSearch);
                    }
                    if is_char('g') {
                        return if modifiers.shift() {
                            self.update(Message::PrevMatch)
                        } else {
                            self.update(Message::NextMatch)
                        };
                    }
                    if is_char('q') || is_char('w') {
                        return self.update(Message::ExitApp);
                    }
                    if is_char('=') || is_char('+') {
                        return self.update(Message::ZoomIn);
                    }
                    if is_char('-') {
                        return self.update(Message::ZoomOut);
                    }
                    if is_char('0') {
                        return self.update(Message::SetFit(FitMode::FitWidth));
                    }
                    if is_char('9') {
                        return self.update(Message::SetFit(FitMode::FitPage));
                    }
                    if is_char('b') {
                        return self.update(Message::ToggleOutline);
                    }
                    if is_char('r') {
                        return if modifiers.shift() {
                            self.update(Message::RotateCcw)
                        } else {
                            self.update(Message::RotateCw)
                        };
                    }
                } else if !captured {
                    match key {
                        Key::Named(Named::PageDown) | Key::Named(Named::ArrowRight) => {
                            return self.update(Message::NextPage);
                        }
                        Key::Named(Named::PageUp) | Key::Named(Named::ArrowLeft) => {
                            return self.update(Message::PrevPage);
                        }
                        _ if is_char('r') => {
                            return if modifiers.shift() {
                                self.update(Message::RotateCcw)
                            } else {
                                self.update(Message::RotateCw)
                            };
                        }
                        _ if is_char('b') => return self.update(Message::ToggleOutline),
                        _ => {}
                    }
                }
                if matches!(key, Key::Named(Named::Escape)) && self.show_search {
                    self.show_search = false;
                    self.viewer.clear_search();
                }
                if matches!(key, Key::Named(Named::F3)) {
                    return if modifiers.shift() {
                        self.update(Message::PrevMatch)
                    } else {
                        self.update(Message::NextMatch)
                    };
                }
            }
            Message::ExitApp => return fast_exit(),
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let events = event::listen_with(|evt, status, _id| match evt {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modified_key,
                modifiers,
                ..
            }) => Some(Message::KeyEvent {
                key,
                modified_key,
                modifiers,
                captured: status == event::Status::Captured,
            }),
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                Some(Message::ModifiersChanged(m))
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                Some(Message::CursorMoved(position))
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                Some(Message::WheelScrolled(delta))
            }
            Event::Window(window::Event::Resized(size)) => Some(Message::ViewportResized(size)),
            Event::Window(window::Event::Unfocused) => Some(Message::WindowUnfocused),
            Event::Window(window::Event::FileDropped(path)) => Some(Message::OpenPath(path)),
            _ => None,
        });
        let close = window::close_requests().map(|_| Message::ExitApp);
        Subscription::batch([events, close])
    }

    fn view(&self) -> Element<'_, Message> {
        let (vw, vh) = self.content_viewport();
        let zoom_pct = (self.viewer.effective_zoom(vw, vh) * 100.0).round() as u32;
        let page_count = self.viewer.page_count();

        let toolbar = container(
            row![
                toolbar_button("Open", BG_SELECTED, Message::OpenDialog),
                toolbar_button("←", BG_CHROME, Message::PrevPage),
                text_input("0", &self.page_input)
                    .on_input(Message::PageInputChanged)
                    .on_submit(Message::PageInputSubmit)
                    .size(12)
                    .padding([3, 6])
                    .width(Length::Fixed(48.0)),
                text(format!("/ {page_count}")).size(12).color(FG_MUTED),
                toolbar_button("→", BG_CHROME, Message::NextPage),
                toolbar_button("-", BG_CHROME, Message::ZoomOut),
                text(format!("{zoom_pct}%")).size(12).color(FG_TEXT),
                toolbar_button("+", BG_CHROME, Message::ZoomIn),
                toolbar_button(
                    "Fit W",
                    if self.viewer.fit_mode() == FitMode::FitWidth {
                        BG_SELECTED
                    } else {
                        BG_CHROME
                    },
                    Message::SetFit(FitMode::FitWidth),
                ),
                toolbar_button(
                    "Fit Page",
                    if self.viewer.fit_mode() == FitMode::FitPage {
                        BG_SELECTED
                    } else {
                        BG_CHROME
                    },
                    Message::SetFit(FitMode::FitPage),
                ),
                toolbar_button("Rotate", BG_CHROME, Message::RotateCw),
                toolbar_button(
                    "Outline",
                    if self.show_outline {
                        BG_SELECTED
                    } else {
                        BG_CHROME
                    },
                    Message::ToggleOutline,
                ),
                toolbar_button(
                    "Find",
                    if self.show_search {
                        BG_SELECTED
                    } else {
                        BG_CHROME
                    },
                    Message::ToggleSearch,
                ),
            ]
            .push_maybe(
                self.has_saved_password
                    .then(|| toolbar_button("Forget PW", BG_CHROME, Message::ForgetSavedPassword)),
            )
            .push(horizontal_space())
            .push(text(&self.status_msg).size(11).color(FG_MUTED))
            .spacing(6)
            .padding([5, 10])
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .style(|_theme| container::Style {
            background: Some(Background::Color(BG_CHROME)),
            ..container::Style::default()
        });

        let mut root_col = column![toolbar, horizontal_rule(1)];

        if self.show_search {
            let (total, active) = self.viewer.search_status();
            let match_label = if total > 0 {
                format!("{} / {total}", active.map_or(0, |i| i + 1))
            } else {
                String::new()
            };
            let search_bar = container(
                row![
                    text("Find:").size(12).color(FG_MUTED),
                    text_input("Search text...", &self.search_input)
                        .id(self.search_input_id.clone())
                        .on_input(Message::SearchInputChanged)
                        .on_submit(Message::SearchSubmit)
                        .size(12)
                        .padding([3, 6])
                        .width(Length::Fixed(260.0)),
                    toolbar_button("Search", BG_SELECTED, Message::SearchSubmit),
                    toolbar_button("Prev", BG_CHROME, Message::PrevMatch),
                    toolbar_button("Next", BG_CHROME, Message::NextMatch),
                    text(match_label).size(12).color(FG_MUTED),
                    horizontal_space(),
                    toolbar_button("x", BG_CHROME, Message::ToggleSearch),
                ]
                .spacing(6)
                .padding([4, 10])
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .style(|_theme| container::Style {
                background: Some(Background::Color(BG_SIDEBAR)),
                ..container::Style::default()
            });
            root_col = root_col.push(search_bar).push(horizontal_rule(1));
        }

        let canvas_content: Element<'_, Message> =
            if let Some((w, h, ref handle)) = self.current_handle {
                let (display_w, display_h) = self.current_display_size(w, h);
                let content_w = (display_w + 32.0).max(vw);
                let img = iced_image::Image::new(handle.clone())
                    .width(Length::Fixed(display_w))
                    .height(Length::Fixed(display_h));
                let highlights = self.viewer.current_page_highlights();
                let page_visual: Element<'_, Message> = if highlights.is_empty() {
                    img.into()
                } else {
                    let overlay = Canvas::new(HighlightOverlay { highlights })
                        .width(Length::Fixed(display_w))
                        .height(Length::Fixed(display_h));
                    stack![img, overlay].into()
                };
                scrollable(
                    container(page_visual)
                        .padding(16)
                        .width(Length::Fixed(content_w))
                        .align_x(Alignment::Center),
                )
                .id(self.page_scroll_id.clone())
                .direction(Direction::Both {
                    vertical: Scrollbar::default(),
                    horizontal: Scrollbar::default(),
                })
                .on_scroll(Message::PageScrolled)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
            } else if self.rendering {
                container(text("Rendering page...").size(14).color(FG_MUTED))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .into()
            } else {
                container(
                    column![
                        text("Klar PDF").size(22).color(FG_TEXT),
                        text("Drop a .pdf file here or click Open (Ctrl+O)")
                            .size(13)
                            .color(FG_MUTED),
                    ]
                    .spacing(6)
                    .align_x(Alignment::Center),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
            };

        let page_area = container(canvas_content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_theme| container::Style {
                background: Some(Background::Color(BG_CANVAS)),
                ..container::Style::default()
            });

        let body: Element<'_, Message> = if self.show_outline {
            let mut items: Vec<Element<'_, Message>> = vec![
                container(text("OUTLINE").size(10).color(FG_MUTED))
                    .padding([6, 8])
                    .into(),
            ];
            let bookmarks = self.viewer.bookmarks();
            if bookmarks.is_empty() {
                items.push(
                    container(text("No bookmarks").size(11).color(FG_MUTED))
                        .padding([4, 8])
                        .into(),
                );
            } else {
                for bm in bookmarks {
                    let indent = (bm.depth * 12) as f32;
                    let active = bm.page_index == Some(self.viewer.current_page());
                    let msg = bm.page_index.map(Message::GoToPage);
                    let mut btn = button(
                        container(text(bm.title).size(11).color(FG_TEXT)).padding(iced::Padding {
                            left: indent,
                            ..Default::default()
                        }),
                    )
                    .width(Length::Fill)
                    .padding([4, 8])
                    .style(move |_theme, status| {
                        let bg = if active {
                            BG_SELECTED
                        } else {
                            match status {
                                button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                                _ => Color::TRANSPARENT,
                            }
                        };
                        button::Style {
                            background: Some(Background::Color(bg)),
                            text_color: FG_TEXT,
                            border: Border {
                                radius: 2.0.into(),
                                ..Border::default()
                            },
                            ..button::Style::default()
                        }
                    });
                    if let Some(m) = msg {
                        btn = btn.on_press(m);
                    }
                    items.push(btn.into());
                }
            }
            let sidebar = container(scrollable(column(items).spacing(2).padding([4, 4])))
                .width(Length::Fixed(240.0))
                .height(Length::Fill)
                .style(|_theme| container::Style {
                    background: Some(Background::Color(BG_SIDEBAR)),
                    ..container::Style::default()
                });
            row![sidebar, vertical_rule(1), page_area]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            page_area.into()
        };

        let status_bar = container(
            row![
                text(
                    self.viewer
                        .path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "No document".to_owned())
                )
                .size(11)
                .color(FG_MUTED),
                horizontal_space(),
                text(format!(
                    "Rotation: {}°  |  Zoom: {zoom_pct}%",
                    self.viewer.rotation().degrees()
                ))
                .size(11)
                .color(FG_MUTED),
            ]
            .padding([3, 10]),
        )
        .width(Length::Fill)
        .style(|_theme| container::Style {
            background: Some(Background::Color(BG_CHROME)),
            ..container::Style::default()
        });

        root_col = root_col
            .push(body)
            .push(horizontal_rule(1))
            .push(status_bar);

        let base: Element<'_, Message> =
            container(root_col.width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_theme| container::Style {
                    background: Some(Background::Color(BG_CHROME)),
                    ..container::Style::default()
                })
                .into();

        if let Some(ref prompt) = self.password_prompt {
            let file_label = prompt
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| prompt.path.display().to_string());
            let mut modal_col = column![
                text("Password Required").size(16).color(FG_TEXT),
                text(format!("Enter password to open {file_label}"))
                    .size(12)
                    .color(FG_MUTED),
                text_input("Password...", &prompt.input)
                    .id(self.password_input_id.clone())
                    .secure(true)
                    .on_input(Message::PasswordInputChanged)
                    .on_submit(Message::PasswordSubmit)
                    .size(13)
                    .padding([6, 8])
                    .width(Length::Fill),
                checkbox("Remember password in OS keychain", prompt.remember)
                    .on_toggle(Message::PasswordRememberToggled)
                    .size(14)
                    .text_size(12),
            ]
            .spacing(10);

            if let Some(ref err) = prompt.error {
                modal_col = modal_col.push(text(err).size(12).color(FG_ERROR));
            }

            let submit_label = if prompt.submitting {
                "Unlocking..."
            } else {
                "Unlock"
            };
            modal_col = modal_col.push(
                row![
                    horizontal_space(),
                    toolbar_button("Cancel", BG_CHROME, Message::PasswordCancel),
                    toolbar_button(submit_label, BG_SELECTED, Message::PasswordSubmit),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );

            let card = container(modal_col)
                .width(Length::Fixed(380.0))
                .padding(18)
                .style(|_theme| container::Style {
                    background: Some(Background::Color(BG_MODAL)),
                    border: Border {
                        color: BORDER_SUBTLE,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                });

            let overlay = opaque(
                container(center(card))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(|_theme| container::Style {
                        background: Some(Background::Color(BG_BACKDROP)),
                        ..container::Style::default()
                    }),
            );
            stack![base, overlay].into()
        } else {
            base
        }
    }
}

struct HighlightOverlay {
    highlights: Vec<(NormalizedRect, bool)>,
}

impl canvas::Program<Message> for HighlightOverlay {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        let pad = 2.0_f32;
        for &(rect, is_active) in &self.highlights {
            let x = (rect.x0 * w - pad).max(0.0);
            let y = (rect.y0 * h - pad).max(0.0);
            let rw = ((rect.x1 - rect.x0) * w + pad * 2.0).min(w - x).max(2.0);
            let rh = ((rect.y1 - rect.y0) * h + pad * 2.0).min(h - y).max(2.0);
            let fill = if is_active {
                Color::from_rgba(1.0, 0.58, 0.0, 0.34)
            } else {
                Color::from_rgba(1.0, 0.92, 0.23, 0.28)
            };
            frame.fill_rectangle(Point::new(x, y), Size::new(rw, rh), fill);
            if is_active {
                let border = canvas::Path::rectangle(Point::new(x, y), Size::new(rw, rh));
                frame.stroke(
                    &border,
                    canvas::Stroke::default()
                        .with_color(Color::from_rgba(1.0, 0.52, 0.0, 0.95))
                        .with_width(1.5),
                );
            }
        }
        vec![frame.into_geometry()]
    }
}

fn toolbar_button<'a>(label: &'a str, bg_color: Color, msg: Message) -> Element<'a, Message> {
    button(text(label).size(12).color(FG_TEXT))
        .padding([3, 9])
        .style(move |_theme, status| {
            let bg = match status {
                button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                _ => bg_color,
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: FG_TEXT,
                border: Border {
                    color: BORDER_SUBTLE,
                    width: 1.0,
                    radius: 3.0.into(),
                },
                ..button::Style::default()
            }
        })
        .on_press(msg)
        .into()
}

fn fast_exit() -> Task<Message> {
    #[cfg(not(test))]
    {
        klar_pdf_core::diag::info("clean exit");
        std::process::exit(0);
    }
    #[cfg(test)]
    iced::exit()
}

/// Launch the cross-platform `wgpu` PDF viewer GUI.
pub fn run(cfg: GuiConfig) -> iced::Result {
    let icon = window::icon::from_rgba(ICON_RGBA_64.to_vec(), 64, 64).ok();
    iced::application(GuiApp::title, GuiApp::update, GuiApp::view)
        .subscription(GuiApp::subscription)
        .theme(|_| Theme::Dark)
        .window(window::Settings {
            icon,
            exit_on_close_request: false,
            ..window::Settings::default()
        })
        .run_with(move || GuiApp::new(cfg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use klar_pdf_core::{Bookmark, CoreError, DocumentMetadata, MemoryPasswordStore, PageSize};

    struct MockBackend;

    impl PdfBackend for MockBackend {
        fn page_count(&self) -> usize {
            4
        }
        fn page_size(&self, _page_index: usize) -> Result<PageSize, CoreError> {
            Ok(PageSize {
                width_pt: 612.0,
                height_pt: 792.0,
            })
        }
        fn metadata(&self) -> DocumentMetadata {
            DocumentMetadata::default()
        }
        fn bookmarks(&self) -> Vec<Bookmark> {
            vec![Bookmark {
                title: "Intro".to_owned(),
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
            Ok(RenderedPage {
                page_index,
                width: target_width,
                height: target_width,
                rgba: vec![255; (target_width * target_width * 4) as usize].into(),
            })
        }
        fn extract_page_text(&self, page_index: usize) -> Result<String, CoreError> {
            Ok(format!("Page {page_index} hello world"))
        }
    }

    #[test]
    fn gui_handles_navigation_rotation_search_and_stale_render_discard() {
        let (mut app, _) = GuiApp::new_with_store(
            GuiConfig {
                initial_file: None,
                initial_password: None,
            },
            Arc::new(MemoryPasswordStore::new()),
        );
        let _ = app.update(Message::DocumentLoaded {
            req_id: 0,
            path: PathBuf::from("test.pdf"),
            doc_key: None,
            attempted_password: false,
            has_saved_password: false,
            result: Ok(BackendHandle(Arc::new(MockBackend))),
        });
        assert_eq!(app.viewer.page_count(), 4);
        assert!(!app.show_outline);

        // Mouse wheel down on a page that fits vertically advances to page 2
        let _ = app.update(Message::WheelScrolled(ScrollDelta::Lines {
            x: 0.0,
            y: -3.0,
        }));
        assert_eq!(app.viewer.current_page(), 1);
        let _ = app.update(Message::RotateCw);
        assert_eq!(app.viewer.rotation(), Rotation::Deg90);

        // Stale render (req_id != render_gen) must be ignored
        let stale_id = app.render_gen.wrapping_sub(1);
        let _ = app.update(Message::PageRendered {
            req_id: stale_id,
            target_width: 128,
            rotation: Rotation::Deg0,
            result: Err("stale".to_owned()),
        });
        assert!(!app.status_msg.contains("stale"));

        // Deliver a valid rendered page and exercise view() with scrollable Direction::Both
        let valid_id = app.render_gen;
        let _ = app.update(Message::PageRendered {
            req_id: valid_id,
            target_width: 128,
            rotation: Rotation::Deg90,
            result: Ok(RenderedPage {
                page_index: 1,
                width: 128,
                height: 128,
                rgba: vec![255; 128 * 128 * 4].into(),
            }),
        });
        let _ = app.view();
        app.show_outline = true;
        app.show_search = true;
        let _ = app.view();

        // Async search completion updates matches and jumps to first hit
        let _ = app.update(Message::SearchInputChanged("hello".to_owned()));
        let _ = app.update(Message::SearchSubmit);
        let search_id = app.search_gen;
        let hits = MockBackend.search_document("hello").unwrap();
        let _ = app.update(Message::SearchCompleted {
            req_id: search_id,
            query: "hello".to_owned(),
            result: Ok(hits),
        });
        assert_eq!(app.viewer.search_status(), (4, Some(0)));
        assert_eq!(app.viewer.current_page(), 0);
    }

    #[test]
    fn gui_password_prompt_flow_and_cancel() {
        let store = Arc::new(MemoryPasswordStore::new());
        store.set("pdf-sha256:abc", "secret").unwrap();
        let (mut app, _) = GuiApp::new_with_store(
            GuiConfig {
                initial_file: None,
                initial_password: None,
            },
            Arc::clone(&store) as Arc<dyn PasswordStore>,
        );
        let req_id = app.load_gen;

        // Initial PasswordRequired opens modal with no error banner
        let _ = app.update(Message::DocumentLoaded {
            req_id,
            path: PathBuf::from("secret.pdf"),
            doc_key: Some("pdf-sha256:abc".to_owned()),
            attempted_password: false,
            has_saved_password: false,
            result: Err(OpenFailure::PasswordRequired),
        });
        let prompt = app.password_prompt.as_ref().expect("prompt should be open");
        assert!(prompt.error.is_none());
        assert!(!prompt.remember);
        let _ = app.view();

        // Typing a password and toggling Remember updates prompt state
        let _ = app.update(Message::PasswordInputChanged("wrong".to_owned()));
        let _ = app.update(Message::PasswordRememberToggled(true));
        assert_eq!(
            app.password_prompt.as_ref().map(|p| p.input.as_str()),
            Some("wrong")
        );
        assert!(app.password_prompt.as_ref().is_some_and(|p| p.remember));

        // Failed password retry shows error banner, clears input, preserves remember choice
        let _ = app.update(Message::DocumentLoaded {
            req_id: app.load_gen,
            path: PathBuf::from("secret.pdf"),
            doc_key: Some("pdf-sha256:abc".to_owned()),
            attempted_password: true,
            has_saved_password: false,
            result: Err(OpenFailure::PasswordRequired),
        });
        let prompt = app.password_prompt.as_ref().expect("prompt stays open");
        assert!(prompt.error.is_some());
        assert!(prompt.input.is_empty());
        assert!(prompt.remember);
        let _ = app.view();

        // Successful unlock dismisses modal and ForgetSavedPassword deletes from store
        let _ = app.update(Message::DocumentLoaded {
            req_id: app.load_gen,
            path: PathBuf::from("secret.pdf"),
            doc_key: Some("pdf-sha256:abc".to_owned()),
            attempted_password: true,
            has_saved_password: true,
            result: Ok(BackendHandle(Arc::new(MockBackend))),
        });
        assert!(app.password_prompt.is_none());
        assert!(app.has_saved_password);
        assert_eq!(app.viewer.page_count(), 4);

        let _ = app.update(Message::ForgetSavedPassword);
        assert!(!app.has_saved_password);
        assert_eq!(store.get("pdf-sha256:abc"), None);
    }

    #[test]
    fn gui_ctrl_f_keeps_search_open_and_zoomed_wheel_does_not_skip_page() {
        let (mut app, _) = GuiApp::new_with_store(
            GuiConfig {
                initial_file: None,
                initial_password: None,
            },
            Arc::new(MemoryPasswordStore::new()),
        );
        let _ = app.update(Message::DocumentLoaded {
            req_id: app.load_gen,
            path: PathBuf::from("test.pdf"),
            doc_key: None,
            attempted_password: false,
            has_saved_password: false,
            result: Ok(BackendHandle(Arc::new(MockBackend))),
        });

        // Ctrl+F opens search; a second Ctrl+F keeps it open (re-focuses/selects)
        let ctrl_f = Message::KeyEvent {
            key: Key::Character("f".into()),
            modified_key: Key::Character("\x06".into()),
            modifiers: Modifiers::CTRL,
            captured: false,
        };
        let _ = app.update(ctrl_f.clone());
        assert!(app.show_search);
        let _ = app.update(ctrl_f);
        assert!(app.show_search);

        // First submit starts async search; completing delivers 4 matches (match 0);
        // second submit on same query advances synchronously to match 1
        let _ = app.update(Message::SearchInputChanged("hello".to_owned()));
        let _ = app.update(Message::SearchSubmit);
        let search_id = app.search_gen;
        let hits = MockBackend.search_document("hello").unwrap();
        let _ = app.update(Message::SearchCompleted {
            req_id: search_id,
            query: "hello".to_owned(),
            result: Ok(hits),
        });
        assert_eq!(app.viewer.search_status(), (4, Some(0)));
        let _ = app.update(Message::SearchSubmit);
        assert_eq!(app.viewer.search_status(), (4, Some(1)));

        // Window unfocus resets stuck modifiers
        let _ = app.update(Message::ModifiersChanged(Modifiers::CTRL));
        assert!(app.modifiers.command());
        let _ = app.update(Message::WindowUnfocused);
        assert!(app.modifiers.is_empty());

        // PageDown advances, Home/End are intentionally ignored
        let _ = app.update(Message::GoToPage(1));
        let _ = app.update(Message::KeyEvent {
            key: Key::Named(Named::Home),
            modified_key: Key::Named(Named::Home),
            modifiers: Modifiers::empty(),
            captured: false,
        });
        assert_eq!(app.viewer.current_page(), 1);
        let _ = app.update(Message::KeyEvent {
            key: Key::Named(Named::PageDown),
            modified_key: Key::Named(Named::PageDown),
            modifiers: Modifiers::empty(),
            captured: false,
        });
        assert_eq!(app.viewer.current_page(), 2);

        // Zoom in so page is taller than viewport; wheel down at top must NOT flip page
        let _ = app.update(Message::GoToPage(0));
        let _ = app.update(Message::ZoomIn);
        let _ = app.update(Message::ZoomIn);
        let valid_id = app.render_gen;
        let _ = app.update(Message::PageRendered {
            req_id: valid_id,
            target_width: 2400,
            rotation: Rotation::Deg0,
            result: Ok(RenderedPage {
                page_index: 0,
                width: 2400,
                height: 3000,
                rgba: vec![255; 2400 * 3000 * 4].into(),
            }),
        });
        let _ = app.update(Message::WheelScrolled(ScrollDelta::Lines {
            x: 0.0,
            y: -3.0,
        }));
        assert_eq!(app.viewer.current_page(), 0);
    }
}
