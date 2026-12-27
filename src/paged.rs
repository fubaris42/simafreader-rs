use crate::cache::{read_cached_pdf_pages, write_cached_pdf_pages, CachedPdfPages};
use crate::config::Settings;
use crate::model::{
    clean_text, Block, Chapter, DocumentBlock, DocumentFormat, InlineSpan, ParsedDocument, TocEntry,
};
use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Decide whether a PDF/DJVU should open in page-windowed mode.
pub fn should_partial_load(path: &Path, settings: &Settings) -> bool {
    let threshold_mb = settings.pdf_partial_load_threshold_mb;
    if threshold_mb < 0 {
        return false;
    }
    if threshold_mb == 0 {
        return true;
    }
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    bytes >= (threshold_mb as u64) * 1024 * 1024
}

pub fn open_pdf(
    path: &Path,
    settings: &Settings,
    force_full: bool,
) -> Result<ParsedDocument, String> {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let partial = !force_full && should_partial_load(&abs, settings);
    if !partial {
        let stdout = extract_pdf_range(&abs, None, None, settings)?;
        let pages = split_pages(&stdout);
        let count = pages.len();
        return Ok(build_paged_doc(
            &abs,
            DocumentFormat::Pdf,
            pages,
            1,
            Some(count),
            None,
            settings,
        ));
    }
    let total = pdf_page_count(&abs, settings);
    let win = settings.pdf_window_pages.max(5);
    let last = total.map(|t| t.min(win)).unwrap_or(win);
    let pages = load_or_extract_pages(&abs, DocumentFormat::Pdf, 1, last, total, settings)?;
    Ok(build_paged_doc(
        &abs,
        DocumentFormat::Pdf,
        pages,
        1,
        total,
        Some((1, last)),
        settings,
    ))
}

pub fn open_djvu(
    path: &Path,
    settings: &Settings,
    force_full: bool,
) -> Result<ParsedDocument, String> {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let partial = !force_full && should_partial_load(&abs, settings);
    if !partial {
        let stdout = extract_djvu_range(&abs, None, None, settings)?;
        let pages = split_pages(&stdout);
        let count = pages.len();
        return Ok(build_paged_doc(
            &abs,
            DocumentFormat::Djvu,
            pages,
            1,
            Some(count),
            None,
            settings,
        ));
    }
    let total = djvu_page_count(&abs);
    let win = settings.pdf_window_pages.max(5);
    let last = total.map(|t| t.min(win)).unwrap_or(win);
    let pages = load_or_extract_pages(&abs, DocumentFormat::Djvu, 1, last, total, settings)?;
    Ok(build_paged_doc(
        &abs,
        DocumentFormat::Djvu,
        pages,
        1,
        total,
        Some((1, last)),
        settings,
    ))
}

/// Load a window centered on `center_page` for a partially-loaded PDF/DJVU.
pub fn load_page_window(
    path: &Path,
    format: DocumentFormat,
    center_page: usize,
    total_pages: usize,
    settings: &Settings,
) -> Result<ParsedDocument, String> {
    let w = settings.pdf_window_pages.max(5);
    let half = w / 2;
    let mut first = center_page.saturating_sub(half).max(1);
    let last = total_pages.min(first + w - 1).max(first);
    first = last.saturating_sub(w - 1).max(1);
    let pages = load_or_extract_pages(path, format, first, last, Some(total_pages), settings)?;
    Ok(build_paged_doc(
        path,
        format,
        pages,
        first,
        Some(total_pages),
        Some((first, first + w.min(last - first + 1) - 1)),
        settings,
    ))
}

fn load_or_extract_pages(
    path: &Path,
    format: DocumentFormat,
    first: usize,
    last: usize,
    total: Option<usize>,
    settings: &Settings,
) -> Result<Vec<String>, String> {
    let mut cached = read_cached_pdf_pages(settings, path);
    if let Some(ref c) = cached {
        let mut hit = Vec::with_capacity(last - first + 1);
        let mut all_present = true;
        for p in first..=last {
            if let Some(t) = c.pages.get(&p) {
                hit.push(t.clone());
            } else {
                all_present = false;
                break;
            }
        }
        if all_present {
            return Ok(hit);
        }
    }

    let stdout = match format {
        DocumentFormat::Pdf => extract_pdf_range(path, Some(first), Some(last), settings)?,
        DocumentFormat::Djvu => extract_djvu_range(path, Some(first), Some(last), settings)?,
        _ => return Err("not a paged format".to_string()),
    };
    let pages = split_pages(&stdout);

    if settings.cache && settings.cache_max_bytes > 0 {
        let mut map: BTreeMap<usize, String> = cached.take().map(|c| c.pages).unwrap_or_default();
        for (i, text) in pages.iter().enumerate() {
            map.insert(first + i, text.clone());
        }
        write_cached_pdf_pages(
            settings,
            path,
            &CachedPdfPages {
                version: "rs-1".to_string(),
                page_count: total.unwrap_or(first + pages.len().saturating_sub(1)),
                pages: map,
            },
        );
    }

    Ok(pages)
}

fn extract_pdf_range(
    path: &Path,
    first: Option<usize>,
    last: Option<usize>,
    settings: &Settings,
) -> Result<String, String> {
    let bin = settings.pdf.pdftotext_bin.trim();
    let mut args = Vec::new();
    if let Some(f) = first.filter(|&n| n > 1) {
        args.push("-f".to_string());
        args.push(f.to_string());
    }
    if let Some(l) = last.filter(|&n| n > 0) {
        args.push("-l".to_string());
        args.push(l.to_string());
    }
    if settings.pdf.preserve_layout {
        args.push("-layout".to_string());
    }
    args.push(path.to_string_lossy().to_string());
    args.push("-".to_string());
    run_with_timeout(
        bin,
        &args,
        Duration::from_millis(settings.pdf.timeout_ms),
        &format!("PDF support requires {bin} (install poppler-utils)"),
    )
}

fn extract_djvu_range(
    path: &Path,
    first: Option<usize>,
    last: Option<usize>,
    settings: &Settings,
) -> Result<String, String> {
    let mut args = Vec::new();
    if let (Some(f), Some(l)) = (first, last) {
        args.push(format!("-page={f}-{l}"));
    }
    args.push(path.to_string_lossy().to_string());
    run_with_timeout(
        "djvutxt",
        &args,
        Duration::from_millis(settings.pdf.timeout_ms),
        "DJVU support requires djvutxt (install djvulibre-bin)",
    )
}

pub fn pdf_page_count(path: &Path, settings: &Settings) -> Option<usize> {
    let bin = settings.pdf.pdftotext_bin.trim();
    let pdfinfo = if let Some(prefix) = bin.strip_suffix("pdftotext") {
        format!("{prefix}pdfinfo")
    } else {
        "pdfinfo".to_string()
    };
    if let Ok(out) = run_with_timeout(
        &pdfinfo,
        &[path.to_string_lossy().to_string()],
        Duration::from_secs(5),
        "",
    ) {
        for line in out.lines() {
            if let Some(rest) = line.strip_prefix("Pages:") {
                if let Ok(n) = rest.trim().parse::<usize>() {
                    return Some(n);
                }
            }
        }
    }
    None
}

pub fn djvu_page_count(path: &Path) -> Option<usize> {
    let out = run_with_timeout(
        "djvudump",
        &[path.to_string_lossy().to_string()],
        Duration::from_secs(5),
        "",
    )
    .ok()?;
    for line in out.lines() {
        let mut iter = line.split_whitespace();
        while let Some(tok) = iter.next() {
            if let Ok(n) = tok.parse::<usize>() {
                if matches!(iter.next(), Some("page") | Some("pages")) {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn split_pages(stdout: &str) -> Vec<String> {
    let normalized = stdout.replace("\r\n", "\n").replace('\r', "\n");
    let mut pages: Vec<String> = normalized.split('\x0c').map(String::from).collect();
    if pages.len() > 1 && pages.last().map(|s| s.trim().is_empty()).unwrap_or(false) {
        pages.pop();
    }
    pages
}

/// Render a single PDF page to a PNG file using pdftoppm.
fn render_pdf_page(path: &Path, page: usize, dpi: u32, output: &Path) -> Result<(), String> {
    if output.exists() {
        return Ok(());
    }
    let prefix = output.with_extension("");
    let args = vec![
        "-png".to_string(),
        "-r".to_string(),
        dpi.to_string(),
        "-f".to_string(),
        page.to_string(),
        "-l".to_string(),
        page.to_string(),
        path.to_string_lossy().to_string(),
        prefix.to_string_lossy().to_string(),
    ];
    run_with_timeout(
        "pdftoppm",
        &args,
        Duration::from_secs(30),
        "PDF image rendering requires pdftoppm (install poppler-utils)",
    )?;
    // pdftoppm outputs prefix-<page>.png
    let produced = format!("{}-{}.png", prefix.to_string_lossy(), page);
    let produced = std::path::PathBuf::from(&produced);
    if produced.exists() && produced != output {
        let _ = std::fs::rename(&produced, output);
    }
    if !output.exists() {
        return Err(format!("pdftoppm did not produce {}", output.display()));
    }
    Ok(())
}

/// Render a single DJVU page to a PNG file using ddjvu + ImageMagick.
fn render_djvu_page(path: &Path, page: usize, dpi: u32, output: &Path) -> Result<(), String> {
    if output.exists() {
        return Ok(());
    }
    let ppm = output.with_extension("ppm");
    let args = vec![
        "-format=ppm".to_string(),
        format!("-page={page}"),
        path.to_string_lossy().to_string(),
        ppm.to_string_lossy().to_string(),
    ];
    run_with_timeout(
        "ddjvu",
        &args,
        Duration::from_secs(30),
        "DJVU image rendering requires ddjvu (install djvulibre-bin)",
    )?;
    let args = vec![
        ppm.to_string_lossy().to_string(),
        "-density".to_string(),
        dpi.to_string(),
        output.to_string_lossy().to_string(),
    ];
    run_with_timeout(
        "convert",
        &args,
        Duration::from_secs(30),
        "Image conversion requires ImageMagick (convert)",
    )?;
    let _ = std::fs::remove_file(&ppm);
    if !output.exists() {
        return Err(format!("convert did not produce {}", output.display()));
    }
    Ok(())
}

fn build_paged_doc(
    path: &Path,
    format: DocumentFormat,
    pages: Vec<String>,
    first_page: usize,
    total_pages: Option<usize>,
    loaded_range: Option<(usize, usize)>,
    settings: &Settings,
) -> ParsedDocument {
    let mut blocks = Vec::new();
    let mut chapters = Vec::new();
    let mut toc = Vec::new();

    // Image cache directory for rendered pages.
    let image_dir = if settings.pdf.render_page_images {
        let key = path.file_stem().and_then(|s| s.to_str()).unwrap_or("doc");
        let dir = crate::cache::cache_root(settings).join("images").join(key);
        let _ = std::fs::create_dir_all(&dir);
        Some(dir)
    } else {
        None
    };

    for (idx, text) in pages.iter().enumerate() {
        let page_num = first_page + idx;
        let ch_title = format!("Page {page_num}");
        let start = blocks.len();

        // Render page image if enabled.
        if let Some(ref dir) = image_dir {
            let img_path = dir.join(format!("page_{page_num}.png"));
            let rendered = match format {
                DocumentFormat::Pdf => {
                    render_pdf_page(path, page_num, settings.pdf.image_dpi, &img_path)
                }
                DocumentFormat::Djvu => {
                    render_djvu_page(path, page_num, settings.pdf.image_dpi, &img_path)
                }
                _ => Err("unsupported format".to_string()),
            };
            if rendered.is_ok() {
                blocks.push(DocumentBlock {
                    block: Block::Image {
                        src: String::new(),
                        alt: ch_title.clone(),
                        mime: Some("image/png".to_string()),
                        zip_entry: None,
                        file_path: Some(img_path.to_string_lossy().to_string()),
                        reason: None,
                    },
                    chapter_index: page_num.saturating_sub(1),
                    chapter_title: ch_title.clone(),
                    source: format!("p. {page_num} · image"),
                    page: Some(page_num),
                });
            }
        }

        let paragraphs = split_paragraphs(text);
        let count = paragraphs.len() + if image_dir.is_some() { 1 } else { 0 };
        for (local_i, p) in paragraphs.into_iter().enumerate() {
            blocks.push(DocumentBlock {
                block: Block::Paragraph {
                    inlines: vec![InlineSpan::plain(p)],
                },
                chapter_index: page_num.saturating_sub(1),
                chapter_title: ch_title.clone(),
                source: format!("p. {page_num} · block {}", local_i + 1),
                page: Some(page_num),
            });
        }
        chapters.push(Chapter {
            index: page_num.saturating_sub(1),
            title: ch_title.clone(),
            href: None,
            start_block: start,
            block_count: count,
        });
        toc.push(TocEntry {
            title: ch_title,
            level: 0,
            chapter_index: page_num.saturating_sub(1),
            start_block: start,
        });
    }

    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Document")
        .to_string();
    let computed_range = loaded_range.or_else(|| {
        if pages.is_empty() {
            None
        } else {
            Some((first_page, first_page + pages.len() - 1))
        }
    });
    ParsedDocument {
        path: path.to_string_lossy().to_string(),
        format,
        title,
        blocks,
        chapters,
        toc,
        page_count: total_pages.or(Some(first_page + pages.len().saturating_sub(1))),
        loaded_range: computed_range,
    }
}

fn split_paragraphs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            let c = clean_text(&buf);
            if !c.is_empty() {
                out.push(c);
            }
            buf.clear();
        } else {
            if !buf.is_empty() {
                buf.push(' ');
            }
            buf.push_str(line.trim());
        }
    }
    let c = clean_text(&buf);
    if !c.is_empty() {
        out.push(c);
    }
    out
}

fn run_with_timeout(
    bin: &str,
    args: &[String],
    timeout: Duration,
    missing_msg: &str,
) -> Result<String, String> {
    let mut child = unsafe {
        Command::new(bin)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .pre_exec(|| {
                // Put the child in its own process group so a timeout can kill
                // the whole tree (including any helper processes it spawns).
                libc::setpgid(0, 0);
                Ok(())
            })
            .spawn()
    }
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound && !missing_msg.is_empty() {
            missing_msg.to_string()
        } else {
            format!("Could not run {bin}: {e}")
        }
    })?;

    let pid = child.id();
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });

    // Wait for the child on a helper thread so the timeout is a blocking
    // receive instead of a poll loop.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait());
    });

    let status = match rx.recv_timeout(timeout) {
        Ok(Ok(st)) => st,
        Ok(Err(e)) => return Err(format!("wait {bin}: {e}")),
        Err(_) => {
            // Timed out: kill the process and reap it before reporting.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
            let _ = rx.recv();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(format!("{bin} timed out after {}s", timeout.as_secs()));
        }
    };

    let out_bytes = out_handle.join().unwrap_or_default();
    let err_bytes = err_handle.join().unwrap_or_default();
    if !status.success() {
        let err = String::from_utf8_lossy(&err_bytes).trim().to_string();
        return Err(if err.is_empty() {
            format!("{bin} exited with {status}")
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&out_bytes).to_string())
}
