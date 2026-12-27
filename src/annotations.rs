use crate::config::{quarantine_corrupt_file, save_json_atomic};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_HISTORY: usize = 200;
static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnnotationKind {
    Highlight,
    Bookmark,
    Note,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
    pub id: String,
    pub book_path: String,
    pub book_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter: Option<String>,
    pub locator: String,
    pub block_index: usize,
    pub kind: AnnotationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub book_path: String,
    pub book_title: String,
    pub block_index: usize,
    pub percent: u8,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryStore {
    pub global: Vec<HistoryEntry>,
    pub libraries: BTreeMap<String, Vec<HistoryEntry>>,
}

pub fn resolve_data_dir() -> PathBuf {
    if let Ok(v) = env::var("SIMAFREADER_DATA_DIR") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(v) = env::var("XDG_DATA_HOME") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("simafreader");
        }
    }
    match env::var("HOME") {
        Ok(home) if !home.trim().is_empty() => PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("simafreader"),
        _ => crate::config::temp_state_dir("simafreader-data"),
    }
}

pub fn now_iso_approx() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Compact UTC timestamp without pulling in chrono.
    let days = secs / 86_400;
    let sod = secs % 86_400;
    let (h, m, s) = (sod / 3600, (sod % 3600) / 60, sod % 60);
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[allow(clippy::too_many_arguments)]
pub fn make_annotation(
    book_path: &str,
    book_title: &str,
    chapter: Option<String>,
    locator: String,
    block_index: usize,
    kind: AnnotationKind,
    selected_text: Option<String>,
    note: Option<String>,
    percent: Option<u8>,
) -> Annotation {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Annotation {
        id: format!("a{ms:x}{seq:x}"),
        book_path: book_path.to_string(),
        book_title: book_title.to_string(),
        chapter,
        locator,
        block_index,
        kind,
        selected_text,
        note,
        percent: percent.map(|p| p.min(100)),
        created_at: now_iso_approx(),
    }
}

pub fn load_annotations(dir: &Path) -> (Vec<Annotation>, bool) {
    let path = dir.join("annotations.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return (Vec::new(), false);
    };
    match serde_json::from_str::<Vec<Annotation>>(&raw) {
        Ok(list) => (list, false),
        Err(_) => {
            quarantine_corrupt_file(&path);
            (Vec::new(), true)
        }
    }
}

pub fn save_annotations(dir: &Path, items: &[Annotation]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("create dir: {e}"))?;
    save_json_atomic(&dir.join("annotations.json"), &items)
}

pub fn load_history(dir: &Path) -> HistoryStore {
    let path = dir.join("history.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<HistoryStore>(&s).ok())
        .unwrap_or_default()
}

pub fn save_history(dir: &Path, store: &HistoryStore) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("create dir: {e}"))?;
    save_json_atomic(&dir.join("history.json"), store)
}

pub fn touch_history(
    store: &mut HistoryStore,
    book_path: &str,
    book_title: &str,
    block_index: usize,
    percent: u8,
) {
    let entry = HistoryEntry {
        book_path: book_path.to_string(),
        book_title: book_title.to_string(),
        block_index,
        percent: percent.min(100),
        updated_at: now_iso_approx(),
    };
    store.global.retain(|e| e.book_path != book_path);
    store.global.insert(0, entry.clone());
    store.global.truncate(MAX_HISTORY);

    let lib = Path::new(book_path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());
    let list = store.libraries.entry(lib).or_default();
    list.retain(|e| e.book_path != book_path);
    list.insert(0, entry);
    list.truncate(MAX_HISTORY);
}

pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let s = out.trim_matches('-').to_string();
    if s.is_empty() {
        "annotations".to_string()
    } else {
        s
    }
}

pub fn export_markdown(items: &[Annotation], book_path: Option<&str>, hide_notes: bool) -> String {
    let mut grouped: BTreeMap<String, BTreeMap<String, Vec<&Annotation>>> = BTreeMap::new();
    for item in items {
        if let Some(target) = book_path {
            if item.book_path != target {
                continue;
            }
        }
        let chapter = item
            .chapter
            .clone()
            .unwrap_or_else(|| "General".to_string());
        grouped
            .entry(item.book_title.clone())
            .or_default()
            .entry(chapter)
            .or_default()
            .push(item);
    }
    let mut out = String::from("# Annotations\n");
    if grouped.is_empty() {
        out.push_str("\n_No annotations yet._\n");
        return out;
    }
    for (book, chapters) in grouped {
        out.push_str(&format!("\n## {book}\n"));
        for (chapter, mut list) in chapters {
            list.sort_by_key(|a| a.block_index);
            out.push_str(&format!("\n### {chapter}\n\n"));
            for a in list {
                let tag = match a.kind {
                    AnnotationKind::Highlight => "Highlight",
                    AnnotationKind::Bookmark => "Bookmark",
                    AnnotationKind::Note => "Note",
                };
                let pct = a.percent.map(|p| format!(" ({p}%)")).unwrap_or_default();
                let loc = a.locator.replace('`', "'");
                out.push_str(&format!("- **{tag}** · `{loc}`{pct}\n"));
                if let Some(text) = &a.selected_text {
                    if !text.trim().is_empty() {
                        for line in text.lines() {
                            out.push_str(&format!("  > {line}\n"));
                        }
                    }
                }
                if let Some(note) = &a.note {
                    if !note.trim().is_empty() {
                        if hide_notes {
                            out.push_str("  <details><summary>Note</summary>\n\n");
                            for line in note.lines() {
                                out.push_str(&format!("  {line}\n"));
                            }
                            out.push_str("\n  </details>\n");
                        } else {
                            out.push_str(&format!("  - Note: {note}\n"));
                        }
                    }
                }
            }
        }
    }
    out
}
