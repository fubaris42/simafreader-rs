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

const USAGE: &str = "\
simafreader - minimal terminal document reader

Usage: simafreader [OPTIONS] <file>

Options:
  -h, --help              Print this help and exit
  -V, --version           Print version and exit
      --init              Create a default config file and exit
      --zen               Start in zen mode
      --justify           Justify paragraphs
      --graphics <MODE>   Graphics backend: auto|kitty|sixel|iterm2|unicode|none
      --margin <N>        Side margin in characters (0-8)

Supported files: .epub, .html, .htm, .xhtml, .pdf, .djvu, .djv";

struct CliArgs {
    file: Option<String>,
    graphics: Option<String>,
    zen: bool,
    justify: Option<bool>,
    margin: Option<usize>,
    init: bool,
    version: bool,
    help: bool,
}

/// Parse command-line arguments. Returns an error on unknown options or
/// malformed values instead of silently dropping them.
fn parse_cli(args: &[String]) -> Result<CliArgs, String> {
    let mut out = CliArgs {
        file: None,
        graphics: None,
        zen: false,
        justify: None,
        margin: None,
        init: false,
        version: false,
        help: false,
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--help" || a == "-h" {
            out.help = true;
        } else if a == "--init" {
            out.init = true;
        } else if a == "--version" || a == "-V" {
            out.version = true;
        } else if a == "--zen" {
            out.zen = true;
        } else if a == "--justify" {
            out.justify = Some(true);
        } else if a == "--graphics" {
            let Some(val) = args.get(i + 1) else {
                return Err(
                    "--graphics requires a value (auto|kitty|sixel|iterm2|unicode|none)"
                        .to_string(),
                );
            };
            if val.starts_with('-') {
                return Err(
                    "--graphics requires a value (auto|kitty|sixel|iterm2|unicode|none)"
                        .to_string(),
                );
            }
            i += 1;
            out.graphics = Some(val.clone());
        } else if let Some(val) = a.strip_prefix("--graphics=") {
            if val.is_empty() {
                return Err(
                    "--graphics requires a value (auto|kitty|sixel|iterm2|unicode|none)"
                        .to_string(),
                );
            }
            out.graphics = Some(val.to_string());
        } else if a == "--margin" {
            let Some(val) = args.get(i + 1) else {
                return Err("--margin requires a number (0-8)".to_string());
            };
            if val.starts_with('-') {
                return Err("--margin requires a number (0-8)".to_string());
            }
            i += 1;
            out.margin = Some(
                val.trim()
                    .parse::<usize>()
                    .map_err(|_| format!("--margin expects a number 0-8, got '{val}'"))?,
            );
        } else if let Some(val) = a.strip_prefix("--margin=") {
            out.margin = Some(
                val.trim()
                    .parse::<usize>()
                    .map_err(|_| format!("--margin expects a number 0-8, got '{val}'"))?,
            );
        } else if !a.starts_with('-') {
            if out.file.is_some() {
                return Err(format!(
                    "multiple files given: '{}' and '{a}' (only one file can be opened)",
                    out.file.as_deref().unwrap_or_default()
                ));
            }
            out.file = Some(a.to_string());
        } else {
            return Err(format!("unknown option '{a}' (try --help)"));
        }
        i += 1;
    }
    if let Some(g) = out.graphics.as_deref() {
        if config::GraphicsRequest::parse(g).is_none() {
            return Err(format!(
                "invalid --graphics value '{g}' (auto|kitty|sixel|iterm2|unicode|none)"
            ));
        }
    }
    Ok(out)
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
    let cli = match parse_cli(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("simafreader: {e}");
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };

    if cli.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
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

    let (mut settings, warning) = load_settings(&config_dir);
    if let Some(g) = cli.graphics.as_deref() {
        if let Some(req) = GraphicsRequest::parse(g) {
            settings.graphics = req;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn help_flag() {
        assert!(parse_cli(&args(&["--help"])).unwrap().help);
        assert!(parse_cli(&args(&["-h"])).unwrap().help);
    }

    #[test]
    fn unknown_option_is_error() {
        assert!(parse_cli(&args(&["--nope"])).is_err());
        assert!(parse_cli(&args(&["--nope", "book.epub"])).is_err());
    }

    #[test]
    fn graphics_requires_value() {
        assert!(parse_cli(&args(&["--graphics"])).is_err());
        assert!(parse_cli(&args(&["--graphics", "--zen"])).is_err());
        let cli = parse_cli(&args(&["--graphics", "sixel"])).unwrap();
        assert_eq!(cli.graphics.as_deref(), Some("sixel"));
    }

    #[test]
    fn invalid_graphics_value_is_error() {
        assert!(parse_cli(&args(&["--graphics", "bogus"])).is_err());
    }

    #[test]
    fn margin_requires_number() {
        assert!(parse_cli(&args(&["--margin"])).is_err());
        assert!(parse_cli(&args(&["--margin", "abc"])).is_err());
        assert!(parse_cli(&args(&["--margin=abc"])).is_err());
    }

    #[test]
    fn margin_parses() {
        let cli = parse_cli(&args(&["--margin", "4"])).unwrap();
        assert_eq!(cli.margin, Some(4));
        let cli = parse_cli(&args(&["--margin=7"])).unwrap();
        assert_eq!(cli.margin, Some(7));
    }

    #[test]
    fn multiple_files_error() {
        assert!(parse_cli(&args(&["a.epub", "b.epub"])).is_err());
    }

    #[test]
    fn file_with_flags() {
        let cli = parse_cli(&args(&["--zen", "--justify", "doc.xhtml"])).unwrap();
        assert!(cli.zen);
        assert_eq!(cli.justify, Some(true));
        assert_eq!(cli.file.as_deref(), Some("doc.xhtml"));
    }

    #[test]
    fn version_flag() {
        assert!(parse_cli(&args(&["--version"])).unwrap().version);
        assert!(parse_cli(&args(&["-V"])).unwrap().version);
    }
}
