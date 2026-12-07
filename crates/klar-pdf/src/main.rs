#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use klar_pdf_core::{PdfBackend, PdfiumDocument, diag};
use klar_pdf_gui::GuiConfig;

#[cfg(target_os = "windows")]
fn attach_parent_console() {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
    }
    // SAFETY: Standard Win32 kernel32 call; no-op when launched without a parent console.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "klar-pdf",
    version,
    about = "Klar PDF — lightweight, zero-telemetry PDF viewer powered by Google PDFium"
)]
struct Cli {
    /// PDF file to open in the viewer
    file: Option<PathBuf>,

    /// Disable diagnostic file logging
    #[arg(long, global = true)]
    no_log: bool,

    /// Write diagnostic logs to a custom path
    #[arg(long, global = true, value_name = "PATH")]
    log: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Sub>,
}

#[derive(Debug, Subcommand)]
enum Sub {
    /// Print PDF metadata, page count, and outline summary
    Info {
        file: PathBuf,
        /// Optional password for encrypted PDFs
        #[arg(long)]
        password: Option<String>,
    },
    /// Extract plain text from a PDF (all pages or a single 1-based page)
    Text {
        file: PathBuf,
        #[arg(long)]
        page: Option<usize>,
        /// Optional password for encrypted PDFs
        #[arg(long)]
        password: Option<String>,
    },
}

fn main() -> ExitCode {
    #[cfg(target_os = "windows")]
    attach_parent_console();

    let cli = Cli::parse();

    if !cli.no_log
        && let Some(log_path) = cli.log.or_else(diag::default_log_path)
    {
        let _ = diag::init(&log_path);
        diag::info(&format!(
            "startup version={} os={}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        ));
    }

    match cli.command {
        Some(Sub::Info { file, password }) => run_info(&file, password.as_deref()),
        Some(Sub::Text {
            file,
            page,
            password,
        }) => run_text(&file, page, password.as_deref()),
        None => {
            let cfg = GuiConfig {
                initial_file: cli.file,
            };
            if let Err(e) = klar_pdf_gui::run(cfg) {
                diag::error(&format!("gui exited with error: {e}"));
                eprintln!("klar-pdf: {e}");
                return ExitCode::FAILURE;
            }
            diag::info("clean exit");
            ExitCode::SUCCESS
        }
    }
}

fn run_info(file: &std::path::Path, password: Option<&str>) -> ExitCode {
    match PdfiumDocument::open_file(file, password) {
        Ok(doc) => {
            let meta = doc.metadata();
            println!("File:      {}", file.display());
            println!("Pages:     {}", doc.page_count());
            if let Some(t) = meta.title {
                println!("Title:     {t}");
            }
            if let Some(a) = meta.author {
                println!("Author:    {a}");
            }
            if let Ok(sz) = doc.page_size(0) {
                println!("Page 1:    {:.0} x {:.0} pt", sz.width_pt, sz.height_pt);
            }
            let bookmarks = doc.bookmarks();
            println!("Bookmarks: {}", bookmarks.len());
            for bm in bookmarks.iter().take(20) {
                let indent = "  ".repeat(bm.depth + 1);
                match bm.page_index {
                    Some(p) => println!("{indent}- {} (p. {})", bm.title, p + 1),
                    None => println!("{indent}- {}", bm.title),
                }
            }
            if bookmarks.len() > 20 {
                println!("  ... ({} more)", bookmarks.len() - 20);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("klar-pdf: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_text(file: &std::path::Path, page: Option<usize>, password: Option<&str>) -> ExitCode {
    match PdfiumDocument::open_file(file, password) {
        Ok(doc) => {
            let pages: Vec<usize> = match page {
                Some(p) if p >= 1 && p <= doc.page_count() => vec![p - 1],
                Some(p) => {
                    eprintln!(
                        "klar-pdf: invalid page {p} (document has {} pages)",
                        doc.page_count()
                    );
                    return ExitCode::FAILURE;
                }
                None => (0..doc.page_count()).collect(),
            };
            for idx in pages {
                match doc.extract_page_text(idx) {
                    Ok(txt) => println!("{txt}"),
                    Err(e) => {
                        eprintln!("klar-pdf: page {} text error: {e}", idx + 1);
                        return ExitCode::FAILURE;
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("klar-pdf: {e}");
            ExitCode::FAILURE
        }
    }
}
