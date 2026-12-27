use crate::config::GraphicsRequest;
use crate::model::{is_supported_image_mime, Block, RgbaImage, MAX_IMAGE_BYTES};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use image::imageops::FilterType;
use image::ImageFormat;
use std::collections::{HashMap, VecDeque};
use std::env;
use std::fs::File;
use std::io::{Cursor, IsTerminal, Read};
use std::path::Path;
use zip::ZipArchive;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsBackend {
    Kitty,
    Sixel,
    Iterm2,
    Unicode,
    None,
}

impl GraphicsBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::Sixel => "sixel",
            Self::Iterm2 => "iterm2",
            Self::Unicode => "unicode",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Multiplexer {
    Tmux,
    Zellij,
    None,
}

#[derive(Debug, Clone)]
pub struct GraphicsResolution {
    pub backend: GraphicsBackend,
    pub reason: String,
    pub multiplexer: Multiplexer,
}

pub fn resolve_graphics(req: GraphicsRequest) -> GraphicsResolution {
    let multiplexer = if env::var_os("TMUX").is_some() {
        Multiplexer::Tmux
    } else if env::var_os("ZELLIJ").is_some() {
        Multiplexer::Zellij
    } else {
        Multiplexer::None
    };

    if req != GraphicsRequest::Auto {
        let backend = match req {
            GraphicsRequest::Kitty => GraphicsBackend::Kitty,
            GraphicsRequest::Sixel => GraphicsBackend::Sixel,
            GraphicsRequest::Iterm2 => GraphicsBackend::Iterm2,
            GraphicsRequest::Unicode => GraphicsBackend::Unicode,
            GraphicsRequest::None => GraphicsBackend::None,
            GraphicsRequest::Auto => unreachable!(),
        };
        return GraphicsResolution {
            backend,
            reason: format!("forced by request ({})", backend.as_str()),
            multiplexer,
        };
    }

    let term = env::var("TERM").unwrap_or_default().to_ascii_lowercase();
    let program = env::var("TERM_PROGRAM").unwrap_or_default();
    let lc_term = env::var("LC_TERMINAL").unwrap_or_default();

    if env::var_os("KITTY_WINDOW_ID").is_some() || term.contains("kitty") || program == "kitty" {
        return GraphicsResolution {
            backend: GraphicsBackend::Kitty,
            reason: "kitty graphics detected".to_string(),
            multiplexer,
        };
    }
    if matches!(program.as_str(), "iTerm.app" | "WezTerm" | "mintty") || lc_term == "iTerm2" {
        return GraphicsResolution {
            backend: GraphicsBackend::Iterm2,
            reason: format!(
                "{} supports iTerm2 inline images",
                if !program.is_empty() {
                    &program
                } else {
                    &lc_term
                }
            ),
            multiplexer,
        };
    }
    if term.contains("sixel")
        || term.contains("foot")
        || term.contains("mlterm")
        || term.contains("yaft")
        || term.contains("contour")
        || matches!(
            program.as_str(),
            "WezTerm" | "foot" | "mlterm" | "contour" | "Konsole"
        )
    {
        return GraphicsResolution {
            backend: GraphicsBackend::Sixel,
            reason: "sixel support detected".to_string(),
            multiplexer,
        };
    }
    if !std::io::stdout().is_terminal() {
        return GraphicsResolution {
            backend: GraphicsBackend::None,
            reason: "stdout is not a TTY".to_string(),
            multiplexer,
        };
    }
    GraphicsResolution {
        backend: GraphicsBackend::Unicode,
        reason: "no graphics protocol detected; using Unicode half-block fallback".to_string(),
        multiplexer,
    }
}

pub fn wrap_for_multiplexer(seq: &str, mux: Multiplexer) -> String {
    if mux == Multiplexer::Tmux {
        format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
    } else {
        seq.to_string()
    }
}

/// Fit an image inside `(max_cols, max_rows)` preserving aspect ratio (cells are ~1:2).
pub fn fit_cell_box(img_w: u32, img_h: u32, max_cols: usize, max_rows: usize) -> (usize, usize) {
    if img_w == 0 || img_h == 0 || max_cols == 0 || max_rows == 0 {
        return (1, 1);
    }
    let nat_w = img_w as f64;
    let nat_h = (img_h as f64) / 2.0;
    let scale = (max_cols as f64 / nat_w)
        .min(max_rows as f64 / nat_h)
        .min(1.0);
    let cols = (nat_w * scale).round().max(1.0) as usize;
    let rows = (nat_h * scale).round().max(1.0) as usize;
    (cols.min(max_cols), rows.min(max_rows))
}

#[derive(Clone, Copy)]
pub struct HalfBlockCell {
    pub ch: char,
    pub fg: Option<(u8, u8, u8)>,
    pub bg: Option<(u8, u8, u8)>,
}

/// Resample an RGBA image into a `rows x cols` grid of Unicode half-block (`▀`) cells.
pub fn half_block_grid(img: &RgbaImage, cols: usize, rows: usize) -> Vec<Vec<HalfBlockCell>> {
    if img.width == 0 || img.height == 0 || cols == 0 || rows == 0 {
        return Vec::new();
    }
    let target_h = (rows * 2) as u32;
    let target_w = cols as u32;
    let Some(dyn_img) = image::RgbaImage::from_raw(img.width, img.height, img.data.clone()) else {
        return Vec::new();
    };
    let resized = image::DynamicImage::ImageRgba8(dyn_img)
        .resize_exact(target_w, target_h, FilterType::Triangle)
        .to_rgba8();

    let mut grid = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut line = Vec::with_capacity(cols);
        for c in 0..cols {
            let top = resized.get_pixel(c as u32, (r * 2) as u32);
            let bot = resized.get_pixel(c as u32, (r * 2 + 1) as u32);
            let top_on = top[3] >= 128;
            let bot_on = bot[3] >= 128;
            let cell = match (top_on, bot_on) {
                (true, true) => HalfBlockCell {
                    ch: '▀',
                    fg: Some((top[0], top[1], top[2])),
                    bg: Some((bot[0], bot[1], bot[2])),
                },
                (true, false) => HalfBlockCell {
                    ch: '▀',
                    fg: Some((top[0], top[1], top[2])),
                    bg: None,
                },
                (false, true) => HalfBlockCell {
                    ch: '▄',
                    fg: Some((bot[0], bot[1], bot[2])),
                    bg: None,
                },
                (false, false) => HalfBlockCell {
                    ch: ' ',
                    fg: None,
                    bg: None,
                },
            };
            line.push(cell);
        }
        grid.push(line);
    }
    grid
}

/// Encode an RGBA image for Kitty graphics protocol (chunked inline RGBA).
pub fn encode_kitty(img: &RgbaImage, cols: usize, rows: usize, image_id: u32) -> String {
    let payload = BASE64.encode(&img.data);
    const CHUNK: usize = 4096;
    if payload.len() <= CHUNK {
        return format!(
            "\x1b_Ga=T,f=32,s={},v={},c={cols},r={rows},i={image_id},q=2,m=0;{payload}\x1b\\",
            img.width, img.height
        );
    }
    let mut out = String::new();
    let bytes = payload.as_bytes();
    let mut offset = 0;
    let mut first = true;
    while offset < bytes.len() {
        let end = (offset + CHUNK).min(bytes.len());
        let chunk = &payload[offset..end];
        let more = if end < bytes.len() { 1 } else { 0 };
        if first {
            out.push_str(&format!(
                "\x1b_Ga=T,f=32,s={},v={},c={cols},r={rows},i={image_id},q=2,m={more};{chunk}\x1b\\",
                img.width, img.height
            ));
            first = false;
        } else {
            out.push_str(&format!("\x1b_Gm={more};{chunk}\x1b\\"));
        }
        offset = end;
    }
    out
}

pub fn kitty_delete_all() -> &'static str {
    "\x1b_Ga=d,q=2\x1b\\"
}

/// Encode an RGBA image as an iTerm2 inline PNG sequence.
pub fn encode_iterm2(img: &RgbaImage, cols: usize, rows: usize) -> Result<String, String> {
    let png = encode_png(img)?;
    let b64 = BASE64.encode(&png);
    Ok(format!(
        "\x1b]1337;File=inline=1;size={};width={cols};height={rows};preserveAspectRatio=1:{b64}\x07",
        png.len()
    ))
}

/// Encode an RGBA image as a Sixel sequence (64-color palette + RLE).
pub fn encode_sixel(img: &RgbaImage, max_colors: usize) -> String {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut buckets: HashMap<u32, ((u8, u8, u8), usize)> = HashMap::new();
    for px in img.data.as_chunks::<4>().0 {
        if px[3] < 128 {
            continue;
        }
        let key = (((px[0] & 0xfc) as u32) << 16)
            | (((px[1] & 0xfc) as u32) << 8)
            | ((px[2] & 0xfc) as u32);
        buckets
            .entry(key)
            .and_modify(|e| e.1 += 1)
            .or_insert(((px[0], px[1], px[2]), 1));
    }
    let mut sorted: Vec<_> = buckets.into_values().collect();
    sorted.sort_by_key(|b| std::cmp::Reverse(b.1));
    sorted.truncate(max_colors.max(1));
    let palette: Vec<(u8, u8, u8)> = if sorted.is_empty() {
        vec![(0, 0, 0)]
    } else {
        sorted.into_iter().map(|(rgb, _)| rgb).collect()
    };

    let mut near_cache: HashMap<u32, usize> = HashMap::new();
    let mut pixels = vec![-1i16; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            if img.data[i + 3] < 128 {
                continue;
            }
            let (r, g, b) = (img.data[i], img.data[i + 1], img.data[i + 2]);
            let key = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
            let idx = *near_cache.entry(key).or_insert_with(|| {
                let mut best = 0;
                let mut best_d = u32::MAX;
                for (pi, &(pr, pg, pb)) in palette.iter().enumerate() {
                    let dr = r.abs_diff(pr) as u32;
                    let dg = g.abs_diff(pg) as u32;
                    let db = b.abs_diff(pb) as u32;
                    let d = dr * dr + dg * dg + db * db;
                    if d < best_d {
                        best_d = d;
                        best = pi;
                    }
                }
                best
            });
            pixels[y * w + x] = idx as i16;
        }
    }

    let mut out = format!("\x1bPq\"1;1;{w};{h}");
    for (i, (r, g, b)) in palette.iter().enumerate() {
        let pc = |v: u8| ((v as u32 * 100) + 127) / 255;
        out.push_str(&format!("#{i};2;{};{};{}", pc(*r), pc(*g), pc(*b)));
    }
    let mut band = 0;
    while band < h {
        let mut active: Vec<i16> = Vec::new();
        for x in 0..w {
            for k in 0..6 {
                let y = band + k;
                if y >= h {
                    break;
                }
                let v = pixels[y * w + x];
                if v >= 0 && !active.contains(&v) {
                    active.push(v);
                }
            }
        }
        active.sort();
        for color in active {
            out.push_str(&format!("#{color}"));
            let mut run_ch: Option<char> = None;
            let mut run_len = 0usize;
            let flush = |out: &mut String, ch: &mut Option<char>, len: &mut usize| {
                if let Some(c) = *ch {
                    if *len > 3 {
                        out.push_str(&format!("!{}{c}", *len));
                    } else {
                        for _ in 0..*len {
                            out.push(c);
                        }
                    }
                }
                *ch = None;
                *len = 0;
            };
            for x in 0..w {
                let mut bits = 0u8;
                for k in 0..6 {
                    let y = band + k;
                    if y < h && pixels[y * w + x] == color {
                        bits |= 1 << k;
                    }
                }
                let ch = (63 + bits) as char;
                if run_ch == Some(ch) {
                    run_len += 1;
                } else {
                    flush(&mut out, &mut run_ch, &mut run_len);
                    run_ch = Some(ch);
                    run_len = 1;
                }
            }
            flush(&mut out, &mut run_ch, &mut run_len);
            out.push('$');
        }
        out.push('-');
        band += 6;
    }
    out.push_str("\x1b\\");
    out
}

pub fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let Some(rgba) = image::RgbaImage::from_raw(img.width, img.height, img.data.clone()) else {
        return Err("invalid RGBA dimensions".to_string());
    };
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(bytes)
}

/// Bounded LRU cache for lazy-decoded ebook images so big illustrated EPUBs stay light in RAM.
pub struct ImageCache {
    epub_path: Option<String>,
    cache: HashMap<String, Option<RgbaImage>>,
    order: VecDeque<String>,
    max_entries: usize,
}

impl ImageCache {
    pub fn new(epub_path: Option<String>, max_entries: usize) -> Self {
        Self {
            epub_path,
            cache: HashMap::new(),
            order: VecDeque::new(),
            max_entries: max_entries.max(4),
        }
    }

    pub fn get(&mut self, block: &Block) -> Option<RgbaImage> {
        let Block::Image {
            src,
            mime,
            zip_entry,
            file_path,
            reason,
            ..
        } = block
        else {
            return None;
        };
        if reason.is_some() {
            return None;
        }
        let key = if let Some(ze) = zip_entry {
            format!("zip:{ze}")
        } else if let Some(fp) = file_path {
            format!("file:{fp}")
        } else if src.starts_with("data:") {
            format!("data:{}", src.len())
        } else {
            return None;
        };
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let decoded = if !is_supported_image_mime(mime.as_deref(), src) && !src.starts_with("data:")
        {
            None
        } else if let Some(ze) = zip_entry {
            self.load_from_zip(ze).and_then(|b| decode_image(&b))
        } else if let Some(fp) = file_path {
            load_from_file(Path::new(fp)).and_then(|b| decode_image(&b))
        } else if src.starts_with("data:") {
            decode_data_uri(src).and_then(|b| decode_image(&b))
        } else {
            None
        };
        if self.order.len() >= self.max_entries {
            if let Some(old) = self.order.pop_front() {
                self.cache.remove(&old);
            }
        }
        self.order.push_back(key.clone());
        self.cache.insert(key, decoded.clone());
        decoded
    }

    fn load_from_zip(&self, entry_name: &str) -> Option<Vec<u8>> {
        let epub = self.epub_path.as_deref()?;
        let file = File::open(epub).ok()?;
        let mut zip = ZipArchive::new(file).ok()?;
        let entry = zip.by_name(entry_name).ok()?;
        if entry.size() > MAX_IMAGE_BYTES as u64 {
            return None;
        }
        let mut buf = Vec::new();
        entry
            .take(MAX_IMAGE_BYTES as u64)
            .read_to_end(&mut buf)
            .ok()?;
        Some(buf)
    }
}

fn load_from_file(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return None;
    }
    let mut buf = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_IMAGE_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    Some(buf)
}

fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    let (header, data) = uri.split_once(',')?;
    if !header.contains(";base64") {
        return None;
    }
    // Rough size cap before allocating decoded bytes.
    if data.len() > (MAX_IMAGE_BYTES / 3) * 4 + 4 {
        return None;
    }
    BASE64.decode(data.trim()).ok()
}

fn decode_image(bytes: &[u8]) -> Option<RgbaImage> {
    let img = image::load_from_memory(bytes).ok()?;
    // Downscale huge images immediately so memory stays bounded.
    let img = if img.width() > 800 || img.height() > 800 {
        img.resize(800, 800, FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Some(RgbaImage {
        width: rgba.width(),
        height: rgba.height(),
        data: rgba.into_raw(),
    })
}
