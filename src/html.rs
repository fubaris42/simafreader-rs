use crate::mathml::parse_mathml;
use crate::model::{
    clean_text, guess_mime, Align, Block, Chapter, DocumentBlock, DocumentFormat, InlineSpan,
    ParsedDocument, SpanStyle, TableCell, TocEntry,
};
use scraper::node::Node as HtmlNode;
use scraper::{ElementRef, Html, Node};
use std::path::{Path, PathBuf};

/// Context for resolving image references inside an HTML/XHTML chapter.
#[derive(Default)]
pub struct ImageResolver<'a> {
    /// Base directory of the chapter inside an EPUB zip (e.g. "OEBPS/text").
    pub zip_base: Option<&'a str>,
    /// Base directory on disk for standalone HTML files.
    pub file_base: Option<&'a Path>,
}

/// Extract blocks from an HTML or XHTML string.
pub fn html_to_blocks(source: &str, resolver: &ImageResolver<'_>) -> (Option<String>, Vec<Block>) {
    let doc = Html::parse_document(source);
    let mut title = None;
    let mut blocks = Vec::new();
    let root = doc.root_element();

    for child in root.children() {
        if let Some(el) = ElementRef::wrap(child) {
            let name = el.value().name().to_ascii_lowercase();
            if name == "head" {
                title = find_title(el);
            } else if name == "body" {
                walk_blocks(el, resolver, 0, &mut blocks);
                return (title, blocks);
            }
        }
    }
    walk_blocks(root, resolver, 0, &mut blocks);
    (title, blocks)
}

pub fn parse_html_document(path: &Path, source: &str) -> ParsedDocument {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let base = abs.parent();
    let (title, raw_blocks) = html_to_blocks(
        source,
        &ImageResolver {
            zip_base: None,
            file_base: base,
        },
    );
    let fallback = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Document")
        .to_string();
    let doc_title = title.filter(|t| !t.is_empty()).unwrap_or(fallback);
    let mut blocks = Vec::with_capacity(raw_blocks.len());
    let mut toc = Vec::new();
    for (i, block) in raw_blocks.into_iter().enumerate() {
        if let Block::Heading { level, ref inlines } = block {
            let h = clean_text(&crate::model::inlines_text(inlines));
            if !h.is_empty() {
                toc.push(TocEntry {
                    title: h,
                    level: level.saturating_sub(1) as usize,
                    chapter_index: 0,
                    start_block: i,
                });
            }
        }
        blocks.push(DocumentBlock {
            block,
            chapter_index: 0,
            chapter_title: doc_title.clone(),
            source: format!("block {}", i + 1),
            page: None,
        });
    }
    let count = blocks.len();
    ParsedDocument {
        path: abs.to_string_lossy().to_string(),
        format: DocumentFormat::Html,
        title: doc_title.clone(),
        blocks,
        chapters: vec![Chapter {
            index: 0,
            title: doc_title,
            href: None,
            start_block: 0,
            block_count: count,
        }],
        toc,
        page_count: None,
        loaded_range: None,
    }
}

fn find_title(head: ElementRef<'_>) -> Option<String> {
    for desc in head.descendants() {
        if let Some(el) = ElementRef::wrap(desc) {
            if el.value().name().eq_ignore_ascii_case("title") {
                let t = clean_text(&el.text().collect::<String>());
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
    }
    None
}

fn is_skipped(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "head" | "noscript" | "template")
}

fn walk_blocks(
    el: ElementRef<'_>,
    resolver: &ImageResolver<'_>,
    list_depth: usize,
    out: &mut Vec<Block>,
) {
    let mut pending_inlines: Vec<InlineSpan> = Vec::new();
    let flush = |pending: &mut Vec<InlineSpan>, out: &mut Vec<Block>| {
        normalize_inlines(pending);
        if !pending.is_empty() {
            out.push(Block::Paragraph {
                inlines: std::mem::take(pending),
            });
        }
    };

    for child in el.children() {
        match child.value() {
            Node::Text(t) => {
                if !t.text.is_empty() {
                    pending_inlines.push(InlineSpan::plain(t.text.to_string()));
                }
            }
            Node::Element(_) => {
                let Some(child_el) = ElementRef::wrap(child) else {
                    continue;
                };
                let tag = child_el.value().name().to_ascii_lowercase();
                if is_skipped(&tag) {
                    continue;
                }
                match tag.as_str() {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush(&mut pending_inlines, out);
                        let level = tag[1..].parse::<u8>().unwrap_or(1);
                        let mut inlines = Vec::new();
                        collect_inlines(child_el, SpanStyle::default(), &mut inlines);
                        normalize_inlines(&mut inlines);
                        if !inlines.is_empty() {
                            out.push(Block::Heading { level, inlines });
                        }
                    }
                    "p" => {
                        flush(&mut pending_inlines, out);
                        if contains_block_media(child_el) {
                            walk_blocks(child_el, resolver, list_depth, out);
                        } else {
                            let mut inlines = Vec::new();
                            collect_inlines(child_el, SpanStyle::default(), &mut inlines);
                            normalize_inlines(&mut inlines);
                            if !inlines.is_empty() {
                                out.push(Block::Paragraph { inlines });
                            }
                        }
                    }
                    "blockquote" => {
                        flush(&mut pending_inlines, out);
                        let mut inlines = Vec::new();
                        collect_inlines(child_el, SpanStyle::default(), &mut inlines);
                        normalize_inlines(&mut inlines);
                        if !inlines.is_empty() {
                            out.push(Block::Blockquote { inlines });
                        }
                    }
                    "pre" => {
                        flush(&mut pending_inlines, out);
                        let lang = extract_code_lang(child_el);
                        let raw = child_el.text().collect::<String>().replace("\r\n", "\n");
                        let text = raw.trim_matches('\n').to_string();
                        if !text.is_empty() {
                            out.push(Block::Code {
                                language: lang,
                                text,
                            });
                        }
                    }
                    "ul" | "ol" => {
                        flush(&mut pending_inlines, out);
                        let ordered = tag == "ol";
                        let mut idx = child_el
                            .value()
                            .attr("start")
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(1);
                        for li_child in child_el.children() {
                            let Some(li) = ElementRef::wrap(li_child) else {
                                continue;
                            };
                            if !li.value().name().eq_ignore_ascii_case("li") {
                                continue;
                            }
                            let marker = if ordered {
                                let m = format!("{idx}.");
                                idx += 1;
                                m
                            } else {
                                "•".to_string()
                            };
                            let mut inlines = Vec::new();
                            let mut nested = Vec::new();
                            for part in li.children() {
                                if let Some(pel) = ElementRef::wrap(part) {
                                    let ptag = pel.value().name().to_ascii_lowercase();
                                    if matches!(
                                        ptag.as_str(),
                                        "ul" | "ol" | "pre" | "table" | "img" | "figure"
                                    ) {
                                        walk_blocks(pel, resolver, list_depth + 1, &mut nested);
                                        continue;
                                    }
                                    collect_inlines(pel, SpanStyle::default(), &mut inlines);
                                } else if let Node::Text(t) = part.value() {
                                    inlines.push(InlineSpan::plain(t.text.to_string()));
                                }
                            }
                            normalize_inlines(&mut inlines);
                            if !inlines.is_empty() {
                                out.push(Block::ListItem {
                                    depth: list_depth,
                                    marker,
                                    inlines,
                                });
                            }
                            out.extend(nested);
                        }
                    }
                    "table" => {
                        flush(&mut pending_inlines, out);
                        if let Some(table) = parse_table(child_el) {
                            out.push(table);
                        }
                    }
                    "img" | "image" => {
                        flush(&mut pending_inlines, out);
                        if let Some(img) = parse_image(child_el, resolver) {
                            out.push(img);
                        }
                    }
                    "math" => {
                        flush(&mut pending_inlines, out);
                        let block_mode = child_el
                            .value()
                            .attr("display")
                            .map(|d| d.eq_ignore_ascii_case("block"))
                            .unwrap_or(false);
                        out.push(parse_mathml(&child_el.html(), block_mode));
                    }
                    "hr" => {
                        flush(&mut pending_inlines, out);
                        out.push(Block::Hr);
                    }
                    "br" => {
                        pending_inlines.push(InlineSpan::plain("\n"));
                    }
                    "div" | "section" | "article" | "main" | "aside" | "header" | "footer"
                    | "nav" | "figure" | "figcaption" | "details" | "summary" | "svg" => {
                        flush(&mut pending_inlines, out);
                        if tag == "svg" {
                            // Extract embedded <image href="..."> inside SVG wrappers common in EPUB covers.
                            for desc in child_el.descendants() {
                                if let Some(img_el) = ElementRef::wrap(desc) {
                                    if img_el.value().name().eq_ignore_ascii_case("image") {
                                        if let Some(img) = parse_image(img_el, resolver) {
                                            out.push(img);
                                        }
                                    }
                                }
                            }
                        } else {
                            walk_blocks(child_el, resolver, list_depth, out);
                        }
                    }
                    _ => {
                        collect_inlines(child_el, SpanStyle::default(), &mut pending_inlines);
                    }
                }
            }
            _ => {}
        }
    }
    flush(&mut pending_inlines, out);
}

fn contains_block_media(el: ElementRef<'_>) -> bool {
    el.descendants().skip(1).any(|d| {
        matches!(
            d.value(),
            HtmlNode::Element(e)
                if matches!(e.name().to_ascii_lowercase().as_str(), "img" | "image" | "math" | "table" | "pre")
        )
    })
}

fn collect_inlines(el: ElementRef<'_>, inherited: SpanStyle, out: &mut Vec<InlineSpan>) {
    let tag = el.value().name().to_ascii_lowercase();
    if is_skipped(&tag) {
        return;
    }
    let mut style = inherited;
    match tag.as_str() {
        "b" | "strong" => style.bold = true,
        "i" | "em" | "cite" | "var" | "dfn" => style.italic = true,
        "u" | "ins" => style.underline = true,
        "s" | "del" | "strike" => style.strike = true,
        "code" | "kbd" | "samp" | "tt" => style.code = true,
        "small" | "sub" | "sup" => style.dim = true,
        "a" => {
            style.link = true;
            style.underline = true;
            if let Some(href) = el.value().attr("href") {
                style.href = Some(href.to_string());
            }
        }
        "br" => {
            out.push(InlineSpan {
                text: "\n".to_string(),
                style,
            });
            return;
        }
        "math" => {
            if let Block::Math { linear_text, .. } = parse_mathml(&el.html(), false) {
                out.push(InlineSpan {
                    text: linear_text,
                    style,
                });
            }
            return;
        }
        "img" => {
            let alt = el.value().attr("alt").unwrap_or("image");
            out.push(InlineSpan {
                text: format!("[img: {alt}]"),
                style: SpanStyle { dim: true, ..style },
            });
            return;
        }
        _ => {}
    }

    for child in el.children() {
        match child.value() {
            Node::Text(t) => {
                if !t.text.is_empty() {
                    out.push(InlineSpan {
                        text: t.text.to_string(),
                        style: style.clone(),
                    });
                }
            }
            Node::Element(_) => {
                if let Some(cel) = ElementRef::wrap(child) {
                    collect_inlines(cel, style.clone(), out);
                }
            }
            _ => {}
        }
    }
}

fn normalize_inlines(inlines: &mut Vec<InlineSpan>) {
    let mut cleaned: Vec<InlineSpan> = Vec::with_capacity(inlines.len());
    let mut prev_ws = true;
    for mut span in inlines.drain(..) {
        let mut s = String::with_capacity(span.text.len());
        for ch in span.text.chars() {
            if ch == '\n' {
                if !s.ends_with('\n') && !cleaned.is_empty() {
                    s.push('\n');
                }
                prev_ws = true;
            } else if ch.is_whitespace() {
                if !prev_ws {
                    s.push(' ');
                    prev_ws = true;
                }
            } else {
                let c = ch as u32;
                if c <= 0x08 || c == 0x0b || c == 0x0c || (0x0e..=0x1f).contains(&c) || c == 0x7f {
                    continue;
                }
                s.push(ch);
                prev_ws = false;
            }
        }
        if !s.is_empty() {
            span.text = s;
            cleaned.push(span);
        }
    }
    if let Some(last) = cleaned.last_mut() {
        let trimmed = last.text.trim_end().to_string();
        if trimmed.is_empty() {
            cleaned.pop();
        } else {
            last.text = trimmed;
        }
    }
    *inlines = cleaned;
}

fn extract_code_lang(pre: ElementRef<'_>) -> Option<String> {
    let check = |el: ElementRef<'_>| -> Option<String> {
        let class = el.value().attr("class")?;
        for tok in class.split_whitespace() {
            if let Some(lang) = tok
                .strip_prefix("language-")
                .or_else(|| tok.strip_prefix("lang-"))
            {
                if !lang.is_empty() {
                    return Some(lang.to_ascii_lowercase());
                }
            }
        }
        None
    };
    if let Some(l) = check(pre) {
        return Some(l);
    }
    for child in pre.children() {
        if let Some(cel) = ElementRef::wrap(child) {
            if cel.value().name().eq_ignore_ascii_case("code") {
                return check(cel);
            }
        }
    }
    None
}

fn parse_table(table: ElementRef<'_>) -> Option<Block> {
    let mut rows = Vec::new();
    for desc in table.descendants() {
        let Some(el) = ElementRef::wrap(desc) else {
            continue;
        };
        if !el.value().name().eq_ignore_ascii_case("tr") {
            continue;
        }
        // Only collect rows belonging to this table (avoid nested table row duplication).
        let nearest_table = el
            .ancestors()
            .filter_map(ElementRef::wrap)
            .find(|a| a.value().name().eq_ignore_ascii_case("table"));
        if nearest_table.map(|t| t.id()) != Some(table.id()) {
            continue;
        }
        let mut cells = Vec::new();
        for c in el.children() {
            let Some(cel) = ElementRef::wrap(c) else {
                continue;
            };
            let cname = cel.value().name().to_ascii_lowercase();
            if cname != "td" && cname != "th" {
                continue;
            }
            let mut inlines = Vec::new();
            collect_inlines(cel, SpanStyle::default(), &mut inlines);
            normalize_inlines(&mut inlines);
            let colspan = cel
                .value()
                .attr("colspan")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 32);
            let rowspan = cel
                .value()
                .attr("rowspan")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 32);
            let align = match cel
                .value()
                .attr("align")
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("center") => Align::Center,
                Some("right") => Align::Right,
                _ => Align::Left,
            };
            cells.push(TableCell {
                inlines,
                colspan,
                rowspan,
                header: cname == "th",
                align,
            });
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    if rows.is_empty() {
        None
    } else {
        Some(Block::Table { rows })
    }
}

fn parse_image(el: ElementRef<'_>, resolver: &ImageResolver<'_>) -> Option<Block> {
    let raw_src = el
        .value()
        .attr("src")
        .or_else(|| el.value().attr("href"))
        .or_else(|| el.value().attr("xlink:href"))?
        .trim()
        .to_string();
    if raw_src.is_empty() {
        return None;
    }
    let alt = clean_text(el.value().attr("alt").unwrap_or(""));
    if raw_src.starts_with("data:") {
        let mime = raw_src
            .strip_prefix("data:")
            .and_then(|s| s.split(';').next())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        return Some(Block::Image {
            src: raw_src,
            alt,
            mime,
            zip_entry: None,
            file_path: None,
            reason: None,
        });
    }
    if raw_src.starts_with("http://") || raw_src.starts_with("https://") {
        return Some(Block::Image {
            src: raw_src,
            alt,
            mime: None,
            zip_entry: None,
            file_path: None,
            reason: Some("remote image not fetched".to_string()),
        });
    }
    let clean_ref = raw_src
        .split('#')
        .next()
        .unwrap_or(&raw_src)
        .split('?')
        .next()
        .unwrap_or(&raw_src);
    let decoded_ref = percent_decode(clean_ref);
    let mime = Some(guess_mime(&decoded_ref).to_string());
    if let Some(zip_base) = resolver.zip_base {
        let entry = resolve_relative_zip(zip_base, &decoded_ref);
        return Some(Block::Image {
            src: raw_src,
            alt,
            mime,
            zip_entry: Some(entry),
            file_path: None,
            reason: None,
        });
    }
    if let Some(file_base) = resolver.file_base {
        let full: PathBuf = file_base.join(&decoded_ref);
        return Some(Block::Image {
            src: raw_src,
            alt,
            mime,
            zip_entry: None,
            file_path: Some(full.to_string_lossy().to_string()),
            reason: None,
        });
    }
    Some(Block::Image {
        src: raw_src,
        alt,
        mime,
        zip_entry: None,
        file_path: None,
        reason: Some("unresolved path".to_string()),
    })
}

pub fn resolve_relative_zip(base_dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let combined = if rel.starts_with('/') {
        rel.trim_start_matches('/').to_string()
    } else if base_dir.is_empty() {
        rel.to_string()
    } else {
        format!("{base_dir}/{rel}")
    };
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_lists_and_code() {
        let html = r#"<html><head><title>Test</title></head><body><h1>One</h1><p>Hello <b>world</b>.</p><ul><li>A</li><li>B</li></ul><pre><code class="language-rust">fn main() {}</code></pre></body></html>"#;
        let (title, blocks) = html_to_blocks(html, &ImageResolver::default());
        assert_eq!(title.as_deref(), Some("Test"));
        assert!(matches!(blocks[0], Block::Heading { level: 1, .. }));
        assert!(matches!(blocks[1], Block::Paragraph { .. }));
        assert!(matches!(blocks[2], Block::ListItem { .. }));
        assert!(matches!(blocks[3], Block::ListItem { .. }));
        assert!(matches!(blocks[4], Block::Code { .. }));
    }

    #[test]
    fn resolves_relative_zip_paths() {
        assert_eq!(
            resolve_relative_zip("OEBPS/text", "../images/fig1.png"),
            "OEBPS/images/fig1.png"
        );
    }
}
