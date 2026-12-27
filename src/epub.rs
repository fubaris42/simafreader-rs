use crate::html::{html_to_blocks, percent_decode, resolve_relative_zip, ImageResolver};
use crate::model::{
    clean_text, Block, Chapter, DocumentBlock, DocumentFormat, ParsedDocument, TocEntry,
    MAX_CHAPTER_BYTES, MAX_EPUB_FILE_BYTES, MAX_EPUB_UNCOMPRESSED_BYTES,
};
use roxmltree::{Document, Node};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use zip::ZipArchive;

struct ManifestItem {
    href: String,
    media_type: String,
    properties: String,
}

pub fn parse_epub(path: &Path) -> Result<ParsedDocument, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if meta.len() > MAX_EPUB_FILE_BYTES {
        return Err(format!(
            "EPUB exceeds {} MB limit ({} MB)",
            MAX_EPUB_FILE_BYTES / (1024 * 1024),
            meta.len() / (1024 * 1024)
        ));
    }
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let file = File::open(&abs).map_err(|e| format!("Open EPUB: {e}"))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("Invalid EPUB zip: {e}"))?;

    // Check uncompressed total cap (zip-bomb guard).
    let mut total_uncompressed: u64 = 0;
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index_raw(i) {
            total_uncompressed = total_uncompressed.saturating_add(entry.size());
            if total_uncompressed > MAX_EPUB_UNCOMPRESSED_BYTES {
                return Err("EPUB uncompressed content exceeds safety limit (200 MB)".to_string());
            }
        }
    }

    let container_xml = read_zip_string(&mut zip, "META-INF/container.xml", 1024 * 1024)?;
    let opf_path = parse_container_opf(&container_xml)?;
    let opf_dir = zip_dirname(&opf_path);
    let opf_xml = read_zip_string(&mut zip, &opf_path, 4 * 1024 * 1024)?;
    let opf_doc = Document::parse(&opf_xml).map_err(|e| format!("Invalid OPF XML: {e}"))?;

    let mut book_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut spine_ids: Vec<String> = Vec::new();
    let mut ncx_id: Option<String> = None;

    for node in opf_doc.descendants() {
        match node.tag_name().name() {
            "title"
                if book_title.is_empty()
                    || node.parent().map(|p| p.tag_name().name()) == Some("metadata") =>
            {
                if let Some(t) = node.text() {
                    let c = clean_text(t);
                    if !c.is_empty() {
                        book_title = c;
                    }
                }
            }
            "item" => {
                if let (Some(id), Some(href)) = (node.attribute("id"), node.attribute("href")) {
                    let full_href = resolve_relative_zip(opf_dir, &percent_decode(href));
                    manifest.insert(
                        id.to_string(),
                        ManifestItem {
                            href: full_href,
                            media_type: node.attribute("media-type").unwrap_or("").to_string(),
                            properties: node.attribute("properties").unwrap_or("").to_string(),
                        },
                    );
                }
            }
            "spine" => {
                if let Some(toc_attr) = node.attribute("toc") {
                    ncx_id = Some(toc_attr.to_string());
                }
            }
            "itemref" => {
                if let Some(idref) = node.attribute("idref") {
                    spine_ids.push(idref.to_string());
                }
            }
            _ => {}
        }
    }

    let mut raw_toc: Vec<(String, String, usize)> = Vec::new();
    // Prefer EPUB3 nav document, fall back to EPUB2 NCX.
    if let Some(nav_item) = manifest
        .values()
        .find(|m| m.properties.split_whitespace().any(|p| p == "nav"))
    {
        if let Ok(nav_html) = read_zip_string(&mut zip, &nav_item.href, 4 * 1024 * 1024) {
            raw_toc = parse_nav_toc(&nav_html, zip_dirname(&nav_item.href));
        }
    }
    if raw_toc.is_empty() {
        let ncx_item = ncx_id
            .as_deref()
            .and_then(|id| manifest.get(id))
            .or_else(|| {
                manifest
                    .values()
                    .find(|m| m.media_type == "application/x-dtbncx+xml")
            });
        if let Some(item) = ncx_item {
            if let Ok(ncx_xml) = read_zip_string(&mut zip, &item.href, 4 * 1024 * 1024) {
                raw_toc = parse_ncx_toc(&ncx_xml, zip_dirname(&item.href));
            }
        }
    }

    let mut blocks: Vec<DocumentBlock> = Vec::new();
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut href_to_chapter: HashMap<String, (usize, usize)> = HashMap::new();

    for id in spine_ids {
        let Some(item) = manifest.get(&id) else {
            continue;
        };
        let Ok(xhtml) = read_zip_string(&mut zip, &item.href, MAX_CHAPTER_BYTES) else {
            continue;
        };
        let base_dir = zip_dirname(&item.href);
        let (ch_title_opt, ch_blocks) = html_to_blocks(
            &xhtml,
            &ImageResolver {
                zip_base: Some(base_dir),
                file_base: None,
            },
        );
        let chapter_index = chapters.len();
        let start_block = blocks.len();
        let chapter_title = ch_title_opt
            .filter(|s| !s.is_empty())
            .or_else(|| {
                ch_blocks.iter().find_map(|b| match b {
                    Block::Heading { inlines, .. } => {
                        let t = clean_text(&crate::model::inlines_text(inlines));
                        (!t.is_empty()).then_some(t)
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| format!("Chapter {}", chapter_index + 1));

        let block_count = ch_blocks.len();
        for (local_i, block) in ch_blocks.into_iter().enumerate() {
            blocks.push(DocumentBlock {
                block,
                chapter_index,
                chapter_title: chapter_title.clone(),
                source: format!("{chapter_title} · block {}", local_i + 1),
                page: None,
            });
        }
        href_to_chapter.insert(item.href.clone(), (chapter_index, start_block));
        chapters.push(Chapter {
            index: chapter_index,
            title: chapter_title,
            href: Some(item.href.clone()),
            start_block,
            block_count,
        });
    }

    if blocks.is_empty() {
        return Err("EPUB contains no readable chapters".to_string());
    }

    let mut toc: Vec<TocEntry> = Vec::new();
    for (title, href, level) in raw_toc {
        let base_href = href.split('#').next().unwrap_or(&href);
        if let Some(&(chapter_index, start_block)) = href_to_chapter.get(base_href) {
            toc.push(TocEntry {
                title,
                level,
                chapter_index,
                start_block,
            });
        }
    }
    if toc.is_empty() {
        toc = chapters
            .iter()
            .map(|c| TocEntry {
                title: c.title.clone(),
                level: 0,
                chapter_index: c.index,
                start_block: c.start_block,
            })
            .collect();
    }

    Ok(ParsedDocument {
        path: abs.to_string_lossy().to_string(),
        format: DocumentFormat::Epub,
        title: book_title,
        blocks,
        chapters,
        toc,
        page_count: None,
        loaded_range: None,
    })
}

fn parse_container_opf(xml: &str) -> Result<String, String> {
    let doc = Document::parse(xml).map_err(|e| format!("Invalid container.xml: {e}"))?;
    for node in doc.descendants() {
        if node.tag_name().name() == "rootfile" {
            if let Some(full) = node.attribute("full-path") {
                return Ok(full.trim_start_matches('/').to_string());
            }
        }
    }
    Err("container.xml missing rootfile full-path".to_string())
}

fn parse_ncx_toc(xml: &str, base_dir: &str) -> Vec<(String, String, usize)> {
    let Ok(doc) = Document::parse(xml) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    fn walk(
        node: Node<'_, '_>,
        base_dir: &str,
        level: usize,
        out: &mut Vec<(String, String, usize)>,
    ) {
        for child in node.children() {
            if child.tag_name().name() != "navPoint" {
                continue;
            }
            let mut label = String::new();
            let mut src = String::new();
            for sub in child.children() {
                match sub.tag_name().name() {
                    "navLabel" => {
                        for t in sub.descendants() {
                            if t.tag_name().name() == "text" {
                                label = clean_text(t.text().unwrap_or(""));
                            }
                        }
                    }
                    "content" => {
                        if let Some(s) = sub.attribute("src") {
                            src = resolve_relative_zip(
                                base_dir,
                                &percent_decode(s.split('#').next().unwrap_or(s)),
                            );
                        }
                    }
                    _ => {}
                }
            }
            if !label.is_empty() && !src.is_empty() {
                out.push((label, src, level));
            }
            walk(child, base_dir, level + 1, out);
        }
    }
    for node in doc.descendants() {
        if node.tag_name().name() == "navMap" {
            walk(node, base_dir, 0, &mut out);
            break;
        }
    }
    out
}

fn parse_nav_toc(html: &str, base_dir: &str) -> Vec<(String, String, usize)> {
    use scraper::{ElementRef, Html};
    let doc = Html::parse_document(html);
    let mut out = Vec::new();
    fn walk_ol(
        el: ElementRef<'_>,
        base_dir: &str,
        level: usize,
        out: &mut Vec<(String, String, usize)>,
    ) {
        for child in el.children() {
            let Some(li) = ElementRef::wrap(child) else {
                continue;
            };
            if !li.value().name().eq_ignore_ascii_case("li") {
                continue;
            }
            for part in li.children() {
                let Some(pel) = ElementRef::wrap(part) else {
                    continue;
                };
                let tag = pel.value().name().to_ascii_lowercase();
                if tag == "a" {
                    if let Some(href) = pel.value().attr("href") {
                        let title = clean_text(&pel.text().collect::<String>());
                        let clean_href = resolve_relative_zip(
                            base_dir,
                            &percent_decode(href.split('#').next().unwrap_or(href)),
                        );
                        if !title.is_empty() && !clean_href.is_empty() {
                            out.push((title, clean_href, level));
                        }
                    }
                } else if tag == "ol" || tag == "ul" {
                    walk_ol(pel, base_dir, level + 1, out);
                }
            }
        }
    }
    for el in doc
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
    {
        if el.value().name().eq_ignore_ascii_case("nav") {
            let is_toc = el
                .value()
                .attr("epub:type")
                .or_else(|| el.value().attr("role"))
                .map(|t| t.contains("toc"))
                .unwrap_or(false);
            if is_toc || out.is_empty() {
                for sub in el.children().filter_map(ElementRef::wrap) {
                    if sub.value().name().eq_ignore_ascii_case("ol") {
                        walk_ol(sub, base_dir, 0, &mut out);
                        if is_toc {
                            return out;
                        }
                    }
                }
            }
        }
    }
    out
}

fn zip_dirname(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

fn read_zip_string(
    zip: &mut ZipArchive<File>,
    entry_name: &str,
    max_bytes: u64,
) -> Result<String, String> {
    let entry = zip
        .by_name(entry_name)
        .map_err(|_| format!("Missing EPUB entry: {entry_name}"))?;
    if entry.size() > max_bytes {
        return Err(format!("EPUB entry {entry_name} exceeds size limit"));
    }
    let mut buf = Vec::new();
    entry
        .take(max_bytes)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Read {entry_name}: {e}"))?;
    Ok(String::from_utf8_lossy(&buf).to_string())
}
