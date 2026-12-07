use std::path::PathBuf;
use std::sync::Arc;

use iced::event::{self, Event};
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::image as iced_image;
use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, row, scrollable, text,
    text_input, vertical_rule,
};
use iced::{
    Alignment, Background, Border, Color, Element, Length, Size, Subscription, Task, Theme, window,
};
use klar_pdf_core::{FitMode, PdfBackend, PdfViewer, PdfiumDocument, RenderedPage, Rotation};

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

#[derive(Debug, Clone)]
pub struct GuiConfig {
    pub initial_file: Option<PathBuf>,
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
enum Message {
    OpenDialog,
    OpenPath(PathBuf),
    DocumentLoaded {
        req_id: u64,
        path: PathBuf,
        result: Result<BackendHandle, String>,
    },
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
    ToggleSearch,
    SearchInputChanged(String),
    SearchSubmit,
    NextMatch,
    PrevMatch,
    ViewportResized(Size),
    KeyEvent {
        key: Key,
        modified_key: Key,
        modifiers: Modifiers,
    },
    ExitApp,
}

struct GuiApp {
    viewer: PdfViewer,
    current_handle: Option<(u32, u32, iced_image::Handle)>,
    viewport_size: Size,
    show_outline: bool,
    show_search: bool,
    page_input: String,
    search_input: String,
    load_gen: u64,
    render_gen: u64,
    rendering: bool,
    status_msg: String,
}

impl GuiApp {
    fn new(cfg: GuiConfig) -> (Self, Task<Message>) {
        let mut app = Self {
            viewer: PdfViewer::new(),
            current_handle: None,
            viewport_size: Size::new(1120.0, 800.0),
            show_outline: false,
            show_search: false,
            page_input: String::new(),
            search_input: String::new(),
            load_gen: 0,
            render_gen: 0,
            rendering: false,
            status_msg: "Drop a PDF file or press Ctrl+O to open".to_owned(),
        };
        let task = if let Some(path) = cfg.initial_file {
            app.spawn_open_path(path)
        } else {
            Task::none()
        };
        (app, task)
    }

    fn content_viewport(&self) -> (f32, f32) {
        let sidebar_w = if self.show_outline { 240.0 } else { 0.0 };
        let chrome_h = if self.show_search { 104.0 } else { 64.0 };
        (
            (self.viewport_size.width - sidebar_w).max(200.0),
            (self.viewport_size.height - chrome_h).max(200.0),
        )
    }

    fn spawn_open_path(&mut self, path: PathBuf) -> Task<Message> {
        self.load_gen = self.load_gen.wrapping_add(1);
        let req_id = self.load_gen;
        self.status_msg = format!("Opening {}...", path.display());
        let p = path.clone();
        Task::perform(
            async move {
                let res = match PdfiumDocument::open_file(&p, None) {
                    Ok(doc) => Ok(BackendHandle(Arc::new(doc))),
                    Err(e) => Err(e.to_string()),
                };
                (path, res)
            },
            move |(path, result)| Message::DocumentLoaded {
                req_id,
                path,
                result,
            },
        )
    }

    fn request_render_current(&mut self) -> Task<Message> {
        let Some(backend) = self.viewer.backend() else {
            return Task::none();
        };
        let (vw, vh) = self.content_viewport();
        let target_width = self.viewer.target_render_width(vw, vh, 1.5);
        let rotation = self.viewer.rotation();
        let page_index = self.viewer.current_page();

        if let Some(hit) = self.viewer.cached_page(target_width) {
            let handle = iced_image::Handle::from_rgba(hit.width, hit.height, hit.rgba.clone());
            self.current_handle = Some((hit.width, hit.height, handle));
            self.rendering = false;
            return Task::none();
        }

        self.render_gen = self.render_gen.wrapping_add(1);
        let req_id = self.render_gen;
        self.rendering = true;
        Task::perform(
            async move {
                backend
                    .render_page(page_index, target_width, rotation)
                    .map_err(|e| e.to_string())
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
                        rfd::FileDialog::new()
                            .add_filter("PDF Documents", &["pdf"])
                            .pick_file()
                    },
                    |picked| match picked {
                        Some(p) => Message::OpenPath(p),
                        None => Message::ViewportResized(Size::ZERO),
                    },
                );
            }
            Message::OpenPath(path) => {
                return self.spawn_open_path(path);
            }
            Message::DocumentLoaded {
                req_id,
                path,
                result,
            } => {
                if req_id != self.load_gen {
                    return Task::none();
                }
                match result {
                    Ok(BackendHandle(backend)) => {
                        let count = backend.page_count();
                        let has_bookmarks = !backend.bookmarks().is_empty();
                        klar_pdf_core::diag::info(&format!(
                            "opened {} ({count} page(s))",
                            path.display()
                        ));
                        self.viewer.load_backend(backend, Some(path));
                        self.current_handle = None;
                        self.show_outline = has_bookmarks;
                        self.sync_page_input();
                        self.status_msg = format!("{count} page(s)");
                        return self.request_render_current();
                    }
                    Err(e) => {
                        klar_pdf_core::diag::error(&format!("open failed: {e}"));
                        self.status_msg = format!("Open error: {e}");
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
                        let handle = iced_image::Handle::from_rgba(
                            page.width,
                            page.height,
                            page.rgba.clone(),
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
                    return self.request_render_current();
                }
            }
            Message::NextPage => {
                if self.viewer.next_page() {
                    self.sync_page_input();
                    return self.request_render_current();
                }
            }
            Message::PageInputChanged(s) => {
                self.page_input = s;
            }
            Message::PageInputSubmit => {
                if let Ok(one_based) = self.page_input.trim().parse::<usize>()
                    && one_based >= 1
                {
                    if self.viewer.go_to_page(one_based - 1) {
                        self.sync_page_input();
                        return self.request_render_current();
                    }
                    self.sync_page_input();
                }
            }
            Message::GoToPage(idx) => {
                if self.viewer.go_to_page(idx) {
                    self.sync_page_input();
                    return self.request_render_current();
                }
            }
            Message::ZoomIn => {
                let (vw, vh) = self.content_viewport();
                self.viewer.zoom_by(1.25, vw, vh);
                return self.request_render_current();
            }
            Message::ZoomOut => {
                let (vw, vh) = self.content_viewport();
                self.viewer.zoom_by(0.80, vw, vh);
                return self.request_render_current();
            }
            Message::SetFit(mode) => {
                self.viewer.set_fit_mode(mode);
                return self.request_render_current();
            }
            Message::RotateCw => {
                self.viewer.rotate_cw();
                return self.request_render_current();
            }
            Message::RotateCcw => {
                self.viewer.rotate_ccw();
                return self.request_render_current();
            }
            Message::ToggleOutline => {
                self.show_outline = !self.show_outline;
                if self.viewer.fit_mode() != FitMode::Custom {
                    return self.request_render_current();
                }
            }
            Message::ToggleSearch => {
                self.show_search = !self.show_search;
            }
            Message::SearchInputChanged(s) => {
                self.search_input = s;
            }
            Message::SearchSubmit => match self.viewer.search(&self.search_input) {
                Ok(count) => {
                    self.sync_page_input();
                    self.status_msg = if count == 0 {
                        format!("No matches for '{}'", self.search_input.trim())
                    } else {
                        format!("Match 1 / {count}")
                    };
                    if count > 0 {
                        return self.request_render_current();
                    }
                }
                Err(e) => {
                    self.status_msg = format!("Search error: {e}");
                }
            },
            Message::NextMatch => {
                if self.viewer.next_match().is_some() {
                    let (total, active) = self.viewer.search_status();
                    self.status_msg = format!("Match {} / {total}", active.map_or(0, |i| i + 1));
                    self.sync_page_input();
                    return self.request_render_current();
                }
            }
            Message::PrevMatch => {
                if self.viewer.prev_match().is_some() {
                    let (total, active) = self.viewer.search_status();
                    self.status_msg = format!("Match {} / {total}", active.map_or(0, |i| i + 1));
                    self.sync_page_input();
                    return self.request_render_current();
                }
            }
            Message::ViewportResized(size) => {
                if size.width > 0.0 && size.height > 0.0 {
                    self.viewport_size = size;
                    if self.viewer.fit_mode() != FitMode::Custom && self.viewer.page_count() > 0 {
                        return self.request_render_current();
                    }
                }
            }
            Message::KeyEvent {
                key,
                modified_key,
                modifiers,
            } => {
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
                        return self.update(Message::ToggleSearch);
                    }
                    if is_char('q') {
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
                } else if !self.show_search {
                    match key {
                        Key::Named(Named::PageDown) | Key::Named(Named::ArrowRight) => {
                            return self.update(Message::NextPage);
                        }
                        Key::Named(Named::PageUp) | Key::Named(Named::ArrowLeft) => {
                            return self.update(Message::PrevPage);
                        }
                        Key::Named(Named::Home) => return self.update(Message::GoToPage(0)),
                        Key::Named(Named::End) => {
                            let last = self.viewer.page_count().saturating_sub(1);
                            return self.update(Message::GoToPage(last));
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
        let events = event::listen_with(|evt, _status, _id| match evt {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modified_key,
                modifiers,
                ..
            }) => Some(Message::KeyEvent {
                key,
                modified_key,
                modifiers,
            }),
            Event::Window(window::Event::Resized(size)) => Some(Message::ViewportResized(size)),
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
                toolbar_button("◀", BG_CHROME, Message::PrevPage),
                text_input("0", &self.page_input)
                    .on_input(Message::PageInputChanged)
                    .on_submit(Message::PageInputSubmit)
                    .size(12)
                    .padding([3, 6])
                    .width(Length::Fixed(48.0)),
                text(format!("/ {page_count}")).size(12).color(FG_MUTED),
                toolbar_button("▶", BG_CHROME, Message::NextPage),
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
                toolbar_button("↻", BG_CHROME, Message::RotateCw),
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
                horizontal_space(),
                text(&self.status_msg).size(11).color(FG_MUTED),
            ]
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
                    toolbar_button("×", BG_CHROME, Message::ToggleSearch),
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
                let display_w = (w as f32 / 1.5).max(100.0);
                let display_h = (h as f32 / 1.5).max(100.0);
                let img = iced_image::Image::new(handle.clone())
                    .width(Length::Fixed(display_w))
                    .height(Length::Fixed(display_h));
                scrollable(
                    container(img)
                        .padding(16)
                        .width(Length::Fill)
                        .align_x(Alignment::Center),
                )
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

        container(root_col.width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_theme| container::Style {
                background: Some(Background::Color(BG_CHROME)),
                ..container::Style::default()
            })
            .into()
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
    use klar_pdf_core::{Bookmark, CoreError, DocumentMetadata, PageSize};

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
                rgba: vec![255; (target_width * target_width * 4) as usize],
            })
        }
        fn extract_page_text(&self, page_index: usize) -> Result<String, CoreError> {
            Ok(format!("Page {page_index} hello world"))
        }
    }

    #[test]
    fn gui_handles_navigation_rotation_search_and_stale_render_discard() {
        let (mut app, _) = GuiApp::new(GuiConfig { initial_file: None });
        let _ = app.update(Message::DocumentLoaded {
            req_id: 0,
            path: PathBuf::from("test.pdf"),
            result: Ok(BackendHandle(Arc::new(MockBackend))),
        });
        assert_eq!(app.viewer.page_count(), 4);
        assert!(app.show_outline);

        let _ = app.update(Message::NextPage);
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

        // Search finds all 4 pages
        let _ = app.update(Message::SearchInputChanged("hello".to_owned()));
        let _ = app.update(Message::SearchSubmit);
        assert_eq!(app.viewer.search_status(), (4, Some(0)));
        assert_eq!(app.viewer.current_page(), 0);
    }
}
