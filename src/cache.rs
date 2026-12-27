use crate::config::Settings;
use crate::model::ParsedDocument;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const CACHE_SCHEMA_VERSION: &str = "rs-1";

#[derive(Serialize, Deserialize)]
struct CachedDocEnvelope {
    version: String,
    doc: ParsedDocument,
}

#[derive(Serialize, Deserialize, Default)]
pub struct CachedPdfPages {
    pub version: String,
    pub page_count: usize,
    pub pages: BTreeMap<usize, String>,
}

pub fn cache_root(settings: &Settings) -> PathBuf {
    if let Some(dir) = settings
        .cache_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(dir);
    }
    if let Ok(xdg) = env::var("XDG_CACHE_HOME") {
        let t = xdg.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("simafreader");
        }
    }
    PathBuf::from(env::var("HOME").unwrap_or_else(|_| ".".to_string()))
        .join(".cache")
        .join("simafreader")
}

pub fn file_cache_key(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(CACHE_SCHEMA_VERSION.as_bytes());
    hasher.update(path.to_string_lossy().as_bytes());
    hasher.update(meta.len().to_le_bytes());
    hasher.update(mtime.to_le_bytes());
    let digest = hasher.finalize();
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn read_cached_doc(settings: &Settings, path: &Path) -> Option<ParsedDocument> {
    if !settings.cache || settings.cache_max_bytes == 0 {
        return None;
    }
    let key = file_cache_key(path)?;
    let dir = cache_root(settings).join("docs");
    let candidates = if settings.cache_compress {
        [
            dir.join(format!("{key}.json.gz")),
            dir.join(format!("{key}.json")),
        ]
    } else {
        [
            dir.join(format!("{key}.json")),
            dir.join(format!("{key}.json.gz")),
        ]
    };
    for candidate in candidates {
        if !candidate.exists() {
            continue;
        }
        match read_bytes_maybe_gz(&candidate)
            .and_then(|b| serde_json::from_slice::<CachedDocEnvelope>(&b).ok())
        {
            Some(env) if env.version == CACHE_SCHEMA_VERSION => return Some(env.doc),
            _ => {
                let _ = fs::remove_file(&candidate);
            }
        }
    }
    None
}

pub fn write_cached_doc(settings: &Settings, path: &Path, doc: &ParsedDocument) {
    if !settings.cache || settings.cache_max_bytes == 0 {
        return;
    }
    let Some(key) = file_cache_key(path) else {
        return;
    };
    let root = cache_root(settings);
    let dir = root.join("docs");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let envelope = CachedDocEnvelope {
        version: CACHE_SCHEMA_VERSION.to_string(),
        doc: doc.clone(),
    };
    let Ok(payload) = serde_json::to_vec(&envelope) else {
        return;
    };
    let target = dir.join(if settings.cache_compress {
        format!("{key}.json.gz")
    } else {
        format!("{key}.json")
    });
    let _ = write_bytes_maybe_gz(&target, &payload, settings.cache_compress);
    prune_cache(&root, settings.cache_max_bytes);
}

pub fn read_cached_pdf_pages(settings: &Settings, path: &Path) -> Option<CachedPdfPages> {
    if !settings.cache || settings.cache_max_bytes == 0 {
        return None;
    }
    let key = file_cache_key(path)?;
    let dir = cache_root(settings).join("paged");
    let candidates = [
        dir.join(format!("{key}.json.gz")),
        dir.join(format!("{key}.json")),
    ];
    for candidate in candidates {
        if !candidate.exists() {
            continue;
        }
        match read_bytes_maybe_gz(&candidate)
            .and_then(|b| serde_json::from_slice::<CachedPdfPages>(&b).ok())
        {
            Some(data) if data.version == CACHE_SCHEMA_VERSION => return Some(data),
            _ => {
                let _ = fs::remove_file(&candidate);
            }
        }
    }
    None
}

pub fn write_cached_pdf_pages(settings: &Settings, path: &Path, data: &CachedPdfPages) {
    if !settings.cache || settings.cache_max_bytes == 0 {
        return;
    }
    let Some(key) = file_cache_key(path) else {
        return;
    };
    let root = cache_root(settings);
    let dir = root.join("paged");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(payload) = serde_json::to_vec(data) else {
        return;
    };
    let target = dir.join(if settings.cache_compress {
        format!("{key}.json.gz")
    } else {
        format!("{key}.json")
    });
    let _ = write_bytes_maybe_gz(&target, &payload, settings.cache_compress);
    prune_cache(&root, settings.cache_max_bytes);
}

fn read_bytes_maybe_gz(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut out = Vec::new();
    if path.extension().and_then(|e| e.to_str()) == Some("gz") {
        GzDecoder::new(file).read_to_end(&mut out).ok()?;
    } else {
        let mut reader = file;
        reader.read_to_end(&mut out).ok()?;
    }
    Some(out)
}

fn write_bytes_maybe_gz(path: &Path, data: &[u8], compress: bool) -> Result<(), std::io::Error> {
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut file = File::create(&tmp)?;
    if compress {
        let mut enc = GzEncoder::new(&mut file, Compression::fast());
        enc.write_all(data)?;
        enc.finish()?;
    } else {
        file.write_all(data)?;
    }
    drop(file);
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Best-effort LRU eviction by mtime when cache grows past max_bytes.
fn prune_cache(root: &Path, max_bytes: u64) {
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for sub in ["docs", "paged"] {
        let Ok(rd) = fs::read_dir(root.join(sub)) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let size = meta.len();
            let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
            total = total.saturating_add(size);
            files.push((p, size, mtime));
        }
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);
    for (p, size, _) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}
