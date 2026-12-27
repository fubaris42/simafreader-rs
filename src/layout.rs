use crate::config::PictureMode;
use crate::graphics::{fit_cell_box, half_block_grid, ImageCache};
use crate::model::{Block, InlineSpan, SpanStyle};
use crate::syntax::highlight_line;
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Default)]
pub struct StyledSpan {
    pub text: String,
    pub style: SpanStyle,
    /// True RGB fg/bg used strictly for ebook image half-block pixels.
    pub rgb_fg: Option<(u8, u8, u8)>,
    pub rgb_bg: Option<(u8, u8, u8)>,
}

impl StyledSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }

    pub fn from_inline(span: &InlineSpan) -> Self {
        Self {
            text: span.text.clone(),
            style: span.style.clone(),
            rgb_fg: None,
            rgb_bg: None,
        }
    }
}

#[derive(Clone)]
pub struct LayoutRow {
    pub block_index: usize,
    pub spans: Vec<StyledSpan>,
}

/// Lay out a single block into terminal rows (terminal-colorscheme attributes only).
pub fn layout_block(
    block_index: usize,
    block: &Block,
    width: usize,
    justify: bool,
    picture_mode: PictureMode,
    images: &mut ImageCache,
) -> Vec<LayoutRow> {
    let w = width.max(8);
    let mut rows = Vec::new();
    match block {
        Block::Heading { level, inlines } => {
            let mut styled: Vec<StyledSpan> = inlines
                .iter()
                .map(|s| {
                    let mut st = s.style.clone();
                    st.bold = true;
                    if *level == 1 {
                        st.underline = true;
                    }
                    StyledSpan {
                        text: s.text.clone(),
                        style: st,
                        ..Default::default()
                    }
                })
                .collect();
            let prefix = if *level > 1 {
                format!("{} ", "#".repeat(*level as usize))
            } else {
                String::new()
            };
            if !prefix.is_empty() {
                styled.insert(
                    0,
                    StyledSpan {
                        text: prefix,
                        style: SpanStyle {
                            dim: true,
                            bold: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                );
            }
            for line in wrap_spans(&styled, w, false) {
                rows.push(LayoutRow {
                    block_index,
                    spans: line,
                });
            }
        }
        Block::Paragraph { inlines } => {
            let styled: Vec<StyledSpan> = inlines.iter().map(StyledSpan::from_inline).collect();
            for line in wrap_spans(&styled, w, justify) {
                rows.push(LayoutRow {
                    block_index,
                    spans: line,
                });
            }
        }
        Block::ListItem {
            depth,
            marker,
            inlines,
        } => {
            let indent = "  ".repeat((*depth).min(6));
            let prefix = format!("{indent}{marker} ");
            let prefix_w = str_width(&prefix);
            let cont_indent = " ".repeat(prefix_w);
            let inner_w = w.saturating_sub(prefix_w).max(6);
            let styled: Vec<StyledSpan> = inlines.iter().map(StyledSpan::from_inline).collect();
            for (li, mut line) in wrap_spans(&styled, inner_w, justify)
                .into_iter()
                .enumerate()
            {
                let lead = if li == 0 {
                    StyledSpan {
                        text: prefix.clone(),
                        style: SpanStyle {
                            dim: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    }
                } else {
                    StyledSpan::plain(cont_indent.clone())
                };
                line.insert(0, lead);
                rows.push(LayoutRow {
                    block_index,
                    spans: line,
                });
            }
        }
        Block::Blockquote { inlines } => {
            let inner_w = w.saturating_sub(2).max(6);
            let styled: Vec<StyledSpan> = inlines
                .iter()
                .map(|s| {
                    let mut st = s.style.clone();
                    st.italic = true;
                    StyledSpan {
                        text: s.text.clone(),
                        style: st,
                        ..Default::default()
                    }
                })
                .collect();
            for mut line in wrap_spans(&styled, inner_w, justify) {
                line.insert(
                    0,
                    StyledSpan {
                        text: "│ ".to_string(),
                        style: SpanStyle {
                            dim: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                );
                rows.push(LayoutRow {
                    block_index,
                    spans: line,
                });
            }
        }
        Block::Code { language, text } => {
            let bar = StyledSpan {
                text: "│ ".to_string(),
                style: SpanStyle {
                    dim: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            if let Some(lang) = language {
                rows.push(LayoutRow {
                    block_index,
                    spans: vec![StyledSpan {
                        text: format!("┌─ {lang}"),
                        style: SpanStyle {
                            dim: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    }],
                });
            }
            for line in text.lines().take(5000) {
                let mut spans = vec![bar.clone()];
                for tok in highlight_line(line, language.as_deref()) {
                    spans.push(StyledSpan::from_inline(&tok));
                }
                rows.push(LayoutRow { block_index, spans });
            }
        }
        Block::Table { rows: trows } => {
            for line in layout_table(trows, w) {
                rows.push(LayoutRow {
                    block_index,
                    spans: line,
                });
            }
        }
        Block::Image {
            alt, src, reason, ..
        } => {
            if picture_mode == PictureMode::Blocks {
                if let Some(rgba) = images.get(block) {
                    let max_cols = w.saturating_sub(2).max(4);
                    let max_rows = 16usize;
                    let (cols, rcount) = fit_cell_box(rgba.width, rgba.height, max_cols, max_rows);
                    let grid = half_block_grid(&rgba, cols, rcount);
                    for gline in grid {
                        let spans = gline
                            .into_iter()
                            .map(|cell| StyledSpan {
                                text: cell.ch.to_string(),
                                style: SpanStyle::default(),
                                rgb_fg: cell.fg,
                                rgb_bg: cell.bg,
                            })
                            .collect();
                        rows.push(LayoutRow { block_index, spans });
                    }
                    let label = if !alt.is_empty() {
                        format!("▣ {alt} ({}×{}, Enter to zoom)", rgba.width, rgba.height)
                    } else {
                        format!("▣ {}×{} (Enter to zoom)", rgba.width, rgba.height)
                    };
                    rows.push(LayoutRow {
                        block_index,
                        spans: vec![StyledSpan {
                            text: truncate_cols(&label, w),
                            style: SpanStyle {
                                dim: true,
                                ..Default::default()
                            },
                            ..Default::default()
                        }],
                    });
                    return rows;
                }
            }
            let label = if !alt.is_empty() {
                alt.as_str()
            } else if src.starts_with("data:") {
                "image"
            } else {
                src.as_str()
            };
            let suffix = reason
                .as_deref()
                .map(|r| format!(" · {r}"))
                .unwrap_or_else(|| " (Enter to view)".to_string());
            rows.push(LayoutRow {
                block_index,
                spans: vec![StyledSpan {
                    text: truncate_cols(&format!("▣ {label}{suffix}"), w),
                    style: SpanStyle {
                        dim: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }],
            });
        }
        Block::Math {
            display_text,
            block_mode,
            ..
        } => {
            let prefix = if *block_mode { "  " } else { "" };
            for line in display_text.lines() {
                rows.push(LayoutRow {
                    block_index,
                    spans: vec![StyledSpan {
                        text: format!("{prefix}{line}"),
                        style: SpanStyle {
                            italic: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    }],
                });
            }
        }
        Block::Hr => {
            rows.push(LayoutRow {
                block_index,
                spans: vec![StyledSpan {
                    text: "─".repeat(w.min(40)),
                    style: SpanStyle {
                        dim: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }],
            });
        }
    }
    if rows.is_empty() {
        rows.push(LayoutRow {
            block_index,
            spans: vec![StyledSpan::plain("")],
        });
    }
    rows
}

fn layout_table(rows: &[Vec<crate::model::TableCell>], width: usize) -> Vec<Vec<StyledSpan>> {
    if rows.is_empty() {
        return Vec::new();
    }
    let col_count = rows
        .iter()
        .map(|r| r.iter().map(|c| c.colspan).sum::<usize>())
        .max()
        .unwrap_or(1)
        .max(1);
    let mut col_w = vec![3usize; col_count];
    for r in rows {
        let mut ci = 0;
        for cell in r {
            if cell.colspan == 1 && ci < col_count {
                let len = str_width(&crate::model::inlines_text(&cell.inlines));
                col_w[ci] = col_w[ci].max(len.min(36));
            }
            ci += cell.colspan;
        }
    }
    // Shrink proportionally if table is wider than viewport.
    let overhead = col_count * 3 + 1;
    let max_body = width.saturating_sub(overhead).max(col_count * 3);
    let total: usize = col_w.iter().sum();
    if total > max_body {
        let scale = max_body as f64 / total as f64;
        for cw in &mut col_w {
            *cw = ((*cw as f64 * scale).floor() as usize).max(3);
        }
    }

    let border = |left: char, mid: char, right: char| -> Vec<StyledSpan> {
        let inner = col_w
            .iter()
            .map(|&cw| "─".repeat(cw + 2))
            .collect::<Vec<_>>()
            .join(&mid.to_string());
        vec![StyledSpan {
            text: format!("{left}{inner}{right}"),
            style: SpanStyle {
                dim: true,
                ..Default::default()
            },
            ..Default::default()
        }]
    };

    let mut out = Vec::new();
    out.push(border('┌', '┬', '┐'));
    for (ri, r) in rows.iter().enumerate() {
        let mut line = Vec::new();
        let mut ci = 0;
        line.push(StyledSpan {
            text: "│".to_string(),
            style: SpanStyle {
                dim: true,
                ..Default::default()
            },
            ..Default::default()
        });
        for cell in r {
            let span_cols = cell.colspan.min(col_count.saturating_sub(ci));
            if span_cols == 0 {
                break;
            }
            let cw: usize = col_w[ci..ci + span_cols].iter().sum::<usize>() + (span_cols - 1) * 3;
            let txt = crate::model::inlines_text(&cell.inlines);
            let clipped = truncate_cols(&txt, cw);
            let pad = cw.saturating_sub(str_width(&clipped));
            let formatted = match cell.align {
                crate::model::Align::Left => format!(" {clipped}{} ", " ".repeat(pad)),
                crate::model::Align::Right => format!(" {}{clipped} ", " ".repeat(pad)),
                crate::model::Align::Center => {
                    let l = pad / 2;
                    let rg = pad - l;
                    format!(" {}{clipped}{} ", " ".repeat(l), " ".repeat(rg))
                }
            };
            line.push(StyledSpan {
                text: formatted,
                style: SpanStyle {
                    bold: cell.header,
                    ..Default::default()
                },
                ..Default::default()
            });
            line.push(StyledSpan {
                text: "│".to_string(),
                style: SpanStyle {
                    dim: true,
                    ..Default::default()
                },
                ..Default::default()
            });
            ci += span_cols;
        }
        out.push(line);
        if ri + 1 < rows.len() {
            out.push(border('├', '┼', '┤'));
        }
    }
    out.push(border('└', '┴', '┘'));
    out
}

/// Word-wrap styled spans to `max_w` columns, honoring explicit `\n` breaks.
pub fn wrap_spans(spans: &[StyledSpan], max_w: usize, justify: bool) -> Vec<Vec<StyledSpan>> {
    let w = max_w.max(1);
    let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
    let mut cur: Vec<StyledSpan> = Vec::new();
    let mut cur_w = 0usize;

    let push_word = |word: &str,
                     style: &SpanStyle,
                     lines: &mut Vec<Vec<StyledSpan>>,
                     cur: &mut Vec<StyledSpan>,
                     cur_w: &mut usize| {
        let ww = str_width(word);
        if *cur_w > 0 && *cur_w + ww > w {
            trim_trailing_space(cur);
            lines.push(std::mem::take(cur));
            *cur_w = 0;
        }
        if ww > w {
            // Hard-break very long tokens (URLs, paths).
            let mut chunk = String::new();
            let mut cw = 0;
            for ch in word.chars() {
                let ch_w = ch.width().unwrap_or(0);
                if cw + ch_w > w && !chunk.is_empty() {
                    cur.push(StyledSpan {
                        text: std::mem::take(&mut chunk),
                        style: style.clone(),
                        ..Default::default()
                    });
                    lines.push(std::mem::take(cur));
                    cw = 0;
                }
                chunk.push(ch);
                cw += ch_w;
            }
            if !chunk.is_empty() {
                cur.push(StyledSpan {
                    text: chunk,
                    style: style.clone(),
                    ..Default::default()
                });
                *cur_w = cw;
            }
            return;
        }
        cur.push(StyledSpan {
            text: word.to_string(),
            style: style.clone(),
            ..Default::default()
        });
        *cur_w += ww;
    };

    for span in spans {
        for (li, seg) in span.text.split('\n').enumerate() {
            if li > 0 {
                trim_trailing_space(&mut cur);
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            let mut word = String::new();
            let mut in_ws = false;
            for ch in seg.chars() {
                let ws = ch.is_whitespace();
                if ws != in_ws && !word.is_empty() {
                    if in_ws {
                        if cur_w > 0 && cur_w < w {
                            cur.push(StyledSpan {
                                text: " ".to_string(),
                                style: span.style.clone(),
                                ..Default::default()
                            });
                            cur_w += 1;
                        }
                    } else {
                        push_word(&word, &span.style, &mut lines, &mut cur, &mut cur_w);
                    }
                    word.clear();
                }
                in_ws = ws;
                word.push(ch);
            }
            if !word.is_empty() {
                if in_ws {
                    if cur_w > 0 && cur_w < w {
                        cur.push(StyledSpan {
                            text: " ".to_string(),
                            style: span.style.clone(),
                            ..Default::default()
                        });
                        cur_w += 1;
                    }
                } else {
                    push_word(&word, &span.style, &mut lines, &mut cur, &mut cur_w);
                }
            }
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        trim_trailing_space(&mut cur);
        lines.push(cur);
    }

    if justify && lines.len() > 1 {
        let last_idx = lines.len() - 1;
        for line in &mut lines[..last_idx] {
            justify_line(line, w);
        }
    }
    for line in &mut lines {
        coalesce_spans(line);
    }
    lines
}

fn coalesce_spans(line: &mut Vec<StyledSpan>) {
    let mut out: Vec<StyledSpan> = Vec::with_capacity(line.len());
    for sp in line.drain(..) {
        if let Some(last) = out.last_mut() {
            if last.style == sp.style && last.rgb_fg == sp.rgb_fg && last.rgb_bg == sp.rgb_bg {
                last.text.push_str(&sp.text);
                continue;
            }
        }
        out.push(sp);
    }
    *line = out;
}

fn trim_trailing_space(line: &mut Vec<StyledSpan>) {
    while let Some(last) = line.last_mut() {
        let t = last.text.trim_end();
        if t.is_empty() {
            line.pop();
        } else {
            if t.len() != last.text.len() {
                last.text = t.to_string();
            }
            break;
        }
    }
}

fn justify_line(line: &mut Vec<StyledSpan>, width: usize) {
    let cur_w: usize = line.iter().map(|s| str_width(&s.text)).sum();
    let gap_slots: Vec<usize> = line
        .iter()
        .enumerate()
        .filter(|(_, s)| s.text == " ")
        .map(|(i, _)| i)
        .collect();
    let extra = width.saturating_sub(cur_w);
    if extra == 0 || gap_slots.is_empty() || extra > gap_slots.len() * 3 {
        return;
    }
    for (n, &idx) in gap_slots.iter().enumerate() {
        let add = extra / gap_slots.len() + if n < extra % gap_slots.len() { 1 } else { 0 };
        if add > 0 {
            line[idx].text.push_str(&" ".repeat(add));
        }
    }
}

pub fn str_width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

pub fn truncate_cols(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let total = str_width(s);
    if total <= max_cols {
        return s.to_string();
    }
    let budget = max_cols.saturating_sub(1);
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
    }
    if max_cols >= 1 {
        out.push('…');
    }
    out
}

pub fn slice_cols(s: &str, start_col: usize, max_cols: usize) -> String {
    let mut out = String::new();
    let mut col = 0usize;
    let mut taken = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if col + cw <= start_col {
            col += cw;
            continue;
        }
        if taken + cw > max_cols {
            break;
        }
        out.push(ch);
        col += cw;
        taken += cw;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_long_paragraph() {
        let spans = vec![StyledSpan::plain("one two three four five six")];
        let lines = wrap_spans(&spans, 10, false);
        assert!(lines.len() >= 3);
        for l in lines {
            let w: usize = l.iter().map(|s| str_width(&s.text)).sum();
            assert!(w <= 10);
        }
    }

    #[test]
    fn truncates_with_ellipsis() {
        assert_eq!(truncate_cols("hello world", 6), "hello…");
    }
}
