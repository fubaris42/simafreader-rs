pub const MAX_EPUB_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_HTML_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_CHAPTER_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_EPUB_UNCOMPRESSED_BYTES: u64 = 200 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocumentFormat {
    Epub,
    Html,
    Pdf,
    Djvu,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SpanStyle {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strike: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub code: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dim: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub link: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InlineSpan {
    pub text: String,
    #[serde(default)]
    pub style: SpanStyle,
}

impl InlineSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: SpanStyle::default(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TableCell {
    pub inlines: Vec<InlineSpan>,
    #[serde(default = "one")]
    pub colspan: usize,
    #[serde(default = "one")]
    pub rowspan: usize,
    #[serde(default)]
    pub header: bool,
    #[serde(default)]
    pub align: Align,
}

fn one() -> usize {
    1
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Block {
    Heading {
        level: u8,
        inlines: Vec<InlineSpan>,
    },
    Paragraph {
        inlines: Vec<InlineSpan>,
    },
    ListItem {
        depth: usize,
        marker: String,
        inlines: Vec<InlineSpan>,
    },
    Blockquote {
        inlines: Vec<InlineSpan>,
    },
    Code {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        text: String,
    },
    Table {
        rows: Vec<Vec<TableCell>>,
    },
    Image {
        src: String,
        #[serde(default)]
        alt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        /// Relative entry path inside the EPUB archive for lazy decoding.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zip_entry: Option<String>,
        /// Local file path for standalone HTML relative images.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_path: Option<String>,
        /// Note when an image cannot be decoded or is remote/oversized.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Math {
        /// Readable Unicode/2D representation.
        display_text: String,
        /// Linear fallback / copy text.
        linear_text: String,
        /// Optional TeX annotation when present in MathML.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        latex: Option<String>,
        #[serde(default)]
        block_mode: bool,
    },
    Hr,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DocumentBlock {
    pub block: Block,
    pub chapter_index: usize,
    pub chapter_title: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Chapter {
    pub index: usize,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    pub start_block: usize,
    pub block_count: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TocEntry {
    pub title: String,
    pub level: usize,
    pub chapter_index: usize,
    pub start_block: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ParsedDocument {
    pub path: String,
    pub format: DocumentFormat,
    pub title: String,
    pub blocks: Vec<DocumentBlock>,
    pub chapters: Vec<Chapter>,
    pub toc: Vec<TocEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_range: Option<(usize, usize)>,
}

/// Plain text representation of a block (for search, copy/yank, and TTS).
pub fn block_text(block: &Block) -> String {
    match block {
        Block::Heading { inlines, .. }
        | Block::Paragraph { inlines }
        | Block::ListItem { inlines, .. }
        | Block::Blockquote { inlines } => inlines_text(inlines),
        Block::Code { text, .. } => text.clone(),
        Block::Table { rows } => rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|c| inlines_text(&c.inlines))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Image { alt, src, .. } => {
            if !alt.trim().is_empty() {
                alt.trim().to_string()
            } else if src.starts_with("data:") {
                "image".to_string()
            } else {
                src.clone()
            }
        }
        Block::Math { linear_text, .. } => linear_text.clone(),
        Block::Hr => String::new(),
    }
}

pub fn inlines_text(inlines: &[InlineSpan]) -> String {
    let mut out = String::new();
    for s in inlines {
        out.push_str(&s.text);
    }
    out
}

pub fn clean_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_ws = true;
    for ch in s.chars() {
        let c = ch as u32;
        if (c <= 0x08) || c == 0x0b || c == 0x0c || (0x0e..=0x1f).contains(&c) || c == 0x7f {
            continue;
        }
        if ch.is_whitespace() {
            if !last_ws {
                out.push(' ');
                last_ws = true;
            }
        } else {
            out.push(ch);
            last_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub fn next_speakable_index(texts: &[String], start: usize) -> Option<usize> {
    (start..texts.len()).find(|&i| !texts[i].trim().is_empty())
}

pub fn guess_mime(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// Decoded RGBA image pixels.
#[derive(Clone)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// Packed RGBA bytes (length = width * height * 4).
    pub data: Vec<u8>,
}

/// Check if a path is an image format we can decode natively.
pub fn is_supported_image_mime(mime: Option<&str>, src: &str) -> bool {
    if let Some(m) = mime {
        let lower = m.to_ascii_lowercase();
        return matches!(
            lower.as_str(),
            "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
        );
    }
    if let Some(ext) = src.rsplit('.').next() {
        return matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp"
        );
    }
    false
}
