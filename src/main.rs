mod annotations;
mod cache;
mod clipboard;
mod config;
mod epub;
mod graphics;
mod html;
mod layout;
mod mathml;
mod model;
mod paged;
mod syntax;
mod tts;
mod tui;

use crate::cache::{read_cached_doc, write_cached_doc};
use crate::config::{init_config, load_settings, resolve_config_dir, GraphicsRequest};
use crate::model::{ParsedDocument, MAX_HTML_FILE_BYTES};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

struct CliArgs {
    file: Option<String>,
    graphics: Option<String>,
    zen: bool,
    justify: Option<bool>,
    margin: Option<usize>,
    init: bool,
    version: bool,
}

fn parse_cli(args: &[String]) -> CliArgs {
    let mut out = CliArgs {
        file: None,
        graphics: None,
        zen: false,
        justify: None,
        margin: None,
        init: false,
        version: false,
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--init" {
            out.init = true;
        } else if a == "--version" || a == "-V" {
            out.version = true;
        } else if a == "--zen" {
            out.zen = true;
        } else if a == "--justify" {
            out.justify = Some(true);
        } else if a == "--graphics" {
            i += 1;
            out.graphics = Some(args.get(i).cloned().unwrap_or_default());
        } else if let Some(val) = a.strip_prefix("--graphics=") {
            out.graphics = Some(val.to_string());
        } else if a == "--margin" {
            i += 1;
            if let Some(Ok(n)) = args.get(i).map(|s| s.parse::<usize>()) {
                out.margin = Some(n);
            }
        } else if let Some(val) = a.strip_prefix("--margin=") {
            if let Ok(n) = val.parse::<usize>() {
                out.margin = Some(n);
            }
        } else if !a.starts_with('-') && out.file.is_none() {
            out.file = Some(a.to_string());
        }
        i += 1;
    }
    out
}

fn load_document(path: &Path, settings: &config::Settings) -> Result<ParsedDocument, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "epub" => {
            if let Some(cached) = read_cached_doc(settings, path) {
                return Ok(cached);
            }
            let doc = epub::parse_epub(path)?;
            write_cached_doc(settings, path, &doc);
            Ok(doc)
        }
        "html" | "htm" | "xhtml" => {
            if let Some(cached) = read_cached_doc(settings, path) {
                return Ok(cached);
            }
            let meta = fs::metadata(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
            if meta.len() > MAX_HTML_FILE_BYTES {
                return Err(format!("HTML exceeds {} MB limit", MAX_HTML_FILE_BYTES / (1024 * 1024)));
            }
            let raw = fs::read_to_string(path).map_err(|e| format!("Read {}: {e}", path.display()))?;
            let doc = html::parse_html_document(path, &raw);
            write_cached_doc(settings, path, &doc);
            Ok(doc)
        }
        "pdf" => paged::open_pdf(path, settings, false),
        "djvu" | "djv" => paged::open_djvu(path, settings, false),
        _ => Err(format!(
            "Unsupported file type '.{ext}'. Supported: .epub, .html, .htm, .xhtml, .pdf, .djvu, .djv"
        )),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cli = parse_cli(&args);

    if cli.version {
        println!("simafreader {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let config_dir = resolve_config_dir();
    if cli.init {
        match init_config(&config_dir) {
            Ok(path) => {
                println!("Created {}", path.display());
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("simafreader: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    let Some(file_arg) = cli.file else {
        eprintln!("Usage: simafreader [--graphics auto|kitty|sixel|iterm2|unicode|none] [--zen] [--justify] [--margin 0-8] [--init] [--version] <file>");
        return ExitCode::FAILURE;
    };

    let (mut settings, mut warning) = load_settings(&config_dir);
    if let Some(g) = cli.graphics.as_deref() {
        if let Some(req) = GraphicsRequest::parse(g) {
            settings.graphics = req;
        } else {
            warning = Some(format!(
                "Invalid --graphics value '{g}', using {}",
                settings.graphics.as_str()
            ));
        }
    }
    if let Some(j) = cli.justify {
        settings.justify = j;
    }
    if let Some(m) = cli.margin {
        settings.margin = m.min(8);
    }

    let path = PathBuf::from(&file_arg);
    let doc = match load_document(&path, &settings) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("simafreader: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut app = tui::App::new(doc, settings, config_dir, warning, cli.zen);
    if let Err(e) = app.run() {
        eprintln!("simafreader: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
