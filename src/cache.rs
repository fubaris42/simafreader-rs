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

const CACHE_SCHEMA_VERSION: &str = "rs-2";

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
    match env::var("HOME") {
        Ok(home) if !home.trim().is_empty() => {
            PathBuf::from(home).join(".cache").join("simafreader")
        }
        // Never fall back to "." — that scatters the cache into whatever
        // directory the program happened to be launched from.
        _ => crate::config::temp_state_dir("simafreader-cache"),
    }
}

/// Content-hash cache key. The old key was (path, size, mtime), so a file
/// replaced in place (e.g. `cp -p`, a backup restore) that happened to keep
/// the same size and mtime served a stale entry. Hashing the full content
/// makes staleness impossible; the canonicalized path is included so that a
/// cached entry always matches the file it was parsed from.
pub fn file_cache_key(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(CACHE_SCHEMA_VERSION.as_bytes());
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    hasher.update(abs.to_string_lossy().as_bytes());
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return None,
        }
    }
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
            Some(env) if env.version == CACHE_SCHEMA_VERSION => {
                // Content-hash key + path overwrite: the cached document keeps
                // the path of the file it was parsed from, so re-anchor it to
                // the file we actually opened.
                let mut doc = env.doc;
                doc.path = fs::canonicalize(path)
                    .unwrap_or_else(|_| path.to_path_buf())
                    .to_string_lossy()
                    .to_string();
                return Some(doc);
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn temp_file(contents: &[u8]) -> PathBuf {
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let path = env::temp_dir().join(format!(
            "simafreader-cache-test-{}-{}.bin",
            std::process::id(),
            n
        ));
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn same_content_at_different_paths_has_different_keys() {
        let a = temp_file(b"identical content");
        let b = temp_file(b"identical content");
        assert_ne!(file_cache_key(&a), file_cache_key(&b));
        let _ = fs::remove_file(&a);
        let _ = fs::remove_file(&b);
    }

    #[test]
    fn different_content_different_key() {
        let a = temp_file(b"content one");
        let b = temp_file(b"content two");
        assert_ne!(file_cache_key(&a), file_cache_key(&b));
        let _ = fs::remove_file(&a);
        let _ = fs::remove_file(&b);
    }

    #[test]
    fn same_path_same_size_different_content_different_key() {
        let path = temp_file(b"original content");
        let k1 = file_cache_key(&path).unwrap();
        let fixed_mtime = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::write(&path, b"replaced content").unwrap();
        let _ = fs::File::open(&path).unwrap().set_modified(fixed_mtime);
        let k2 = file_cache_key(&path).unwrap();
        assert_ne!(k1, k2, "content change must invalidate the key");
        let k3 = file_cache_key(&path).unwrap();
        assert_eq!(k2, k3);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn missing_file_has_no_key() {
        assert!(file_cache_key(Path::new("/nonexistent/simafreader-test")).is_none());
    }
}
