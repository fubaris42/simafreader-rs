use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_PROGRESS_ENTRIES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Engine {
    #[default]
    #[serde(rename = "kokoro")]
    Kokoro,
    #[serde(rename = "edge-tts")]
    EdgeTts,
}

impl Engine {
    pub fn as_str(self) -> &'static str {
        match self {
            Engine::Kokoro => "kokoro",
            Engine::EdgeTts => "edge-tts",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Engine::Kokoro => Engine::EdgeTts,
            Engine::EdgeTts => Engine::Kokoro,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PictureMode {
    #[default]
    Blocks,
    Text,
}

impl PictureMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PictureMode::Blocks => "blocks",
            PictureMode::Text => "text",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            PictureMode::Blocks => PictureMode::Text,
            PictureMode::Text => PictureMode::Blocks,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsRequest {
    #[default]
    Auto,
    Kitty,
    Sixel,
    Iterm2,
    Unicode,
    None,
}

impl GraphicsRequest {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "kitty" => Some(Self::Kitty),
            "sixel" => Some(Self::Sixel),
            "iterm2" => Some(Self::Iterm2),
            "unicode" => Some(Self::Unicode),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PdfConfig {
    pub timeout_ms: u64,
    pub preserve_layout: bool,
    pub pdftotext_bin: String,
    /// Render each page to a PNG image (requires pdftoppm / ddjvu + convert).
    pub render_page_images: bool,
    /// DPI for rendered page images.
    pub image_dpi: u32,
}

impl Default for PdfConfig {
    fn default() -> Self {
        Self {
            timeout_ms: 30_000,
            preserve_layout: true,
            pdftotext_bin: "pdftotext".to_string(),
            render_page_images: true,
            image_dpi: 100,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomVoices {
    pub kokoro: Vec<String>,
    #[serde(rename = "edge-tts")]
    pub edge_tts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub engine: Engine,
    pub voice: String,
    pub speed: f64,
    pub auto_advance: bool,
    pub prefetch_count: usize,
    pub speed_min: f64,
    pub speed_max: f64,
    pub speed_step: f64,
    pub jump_size: usize,
    pub custom_voices: CustomVoices,
    pub edge_player: String,
    pub edge_player_args: Option<Vec<String>>,
    pub kokoro_model_dir: Option<String>,
    pub kokoro_model_path: Option<String>,
    pub kokoro_voices_path: Option<String>,
    pub worker_poll_interval_sec: f64,
    pub player_kill_timeout_sec: f64,
    pub pdf: PdfConfig,
    pub graphics: GraphicsRequest,
    pub margin: usize,
    pub justify: bool,
    pub click_to_jump: bool,
    pub pictures: PictureMode,
    /// PDFs/DJVUs >= this size (MB) use page-windowed loading. 0 = always; -1 = never.
    pub pdf_partial_load_threshold_mb: i64,
    /// Pages per window when partial-loading.
    pub pdf_window_pages: usize,
    /// Enable disk cache for extracted text.
    pub cache: bool,
    /// Cache directory (None = XDG default).
    pub cache_dir: Option<String>,
    /// Max cache size in bytes. 0 disables cache writes.
    pub cache_max_bytes: u64,
    /// Gzip-compress cached entries.
    pub cache_compress: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: Engine::Kokoro,
            voice: "af_heart".to_string(),
            speed: 1.0,
            auto_advance: true,
            prefetch_count: 2,
            speed_min: 0.7,
            speed_max: 1.8,
            speed_step: 0.1,
            jump_size: 10,
            custom_voices: CustomVoices::default(),
            edge_player: "auto".to_string(),
            edge_player_args: None,
            kokoro_model_dir: None,
            kokoro_model_path: None,
            kokoro_voices_path: None,
            worker_poll_interval_sec: 0.02,
            player_kill_timeout_sec: 2.0,
            pdf: PdfConfig::default(),
            graphics: GraphicsRequest::Auto,
            margin: 0,
            justify: false,
            click_to_jump: true,
            pictures: PictureMode::Blocks,
            pdf_partial_load_threshold_mb: 50,
            pdf_window_pages: 50,
            cache: true,
            cache_dir: None,
            cache_max_bytes: 1024 * 1024 * 1024,
            cache_compress: true,
        }
    }
}

impl Settings {
    pub fn voices_for(&self, engine: Engine) -> Vec<String> {
        let defaults: &[&str] = match engine {
            Engine::Kokoro => &["af_heart", "af_bella", "am_michael", "bf_emma", "bm_george"],
            Engine::EdgeTts => &["en-US-AriaNeural", "en-US-GuyNeural", "en-GB-SoniaNeural"],
        };
        let custom = match engine {
            Engine::Kokoro => &self.custom_voices.kokoro,
            Engine::EdgeTts => &self.custom_voices.edge_tts,
        };
        let mut out = Vec::new();
        for v in defaults
            .iter()
            .map(|s| (*s).to_string())
            .chain(custom.iter().cloned())
        {
            if !out.contains(&v) {
                out.push(v);
            }
        }
        if self.engine == engine && !self.voice.is_empty() && !out.contains(&self.voice) {
            out.push(self.voice.clone());
        }
        out
    }

    pub fn normalize(&mut self) {
        self.speed_min = self.speed_min.clamp(0.25, 3.0);
        self.speed_max = self.speed_max.clamp(self.speed_min, 4.0);
        self.speed_step = self.speed_step.clamp(0.01, 1.0);
        self.speed = round_step(
            self.speed.clamp(self.speed_min, self.speed_max),
            self.speed_step,
        );
        self.prefetch_count = self.prefetch_count.min(5);
        self.jump_size = self.jump_size.clamp(1, 200);
        self.margin = self.margin.min(8);
        self.pdf.timeout_ms = self.pdf.timeout_ms.clamp(1_000, 300_000);
        self.worker_poll_interval_sec = self.worker_poll_interval_sec.clamp(0.005, 0.5);
        self.player_kill_timeout_sec = self.player_kill_timeout_sec.clamp(0.5, 10.0);
        self.pdf_window_pages = self.pdf_window_pages.clamp(5, 500);
        if self.pdf.pdftotext_bin.trim().is_empty() {
            self.pdf.pdftotext_bin = "pdftotext".to_string();
        }
        if self.pdf.image_dpi == 0 {
            self.pdf.image_dpi = 100;
        }
        if self.edge_player.trim().is_empty() {
            self.edge_player = "auto".to_string();
        }
    }

    pub fn apply_env(&mut self) {
        if let Ok(v) = env::var("SIMAFREADER_GRAPHICS") {
            if let Some(req) = GraphicsRequest::parse(&v) {
                self.graphics = req;
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_KOKORO_DIR") {
            let t = v.trim();
            if !t.is_empty() {
                self.kokoro_model_dir = Some(t.to_string());
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_KOKORO_MODEL") {
            let t = v.trim();
            if !t.is_empty() {
                self.kokoro_model_path = Some(t.to_string());
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_KOKORO_VOICES") {
            let t = v.trim();
            if !t.is_empty() {
                self.kokoro_voices_path = Some(t.to_string());
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_PLAYER") {
            let t = v.trim();
            if !t.is_empty() {
                self.edge_player = t.to_string();
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_PDFTOTEXT") {
            let t = v.trim();
            if !t.is_empty() {
                self.pdf.pdftotext_bin = t.to_string();
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_PDF_TIMEOUT_MS") {
            if let Ok(n) = v.trim().parse::<u64>() {
                self.pdf.timeout_ms = n.clamp(1_000, 300_000);
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_PREFETCH_COUNT") {
            if let Ok(n) = v.trim().parse::<usize>() {
                self.prefetch_count = n.min(5);
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_WORKER_POLL_SEC") {
            if let Ok(n) = v.trim().parse::<f64>() {
                if n.is_finite() {
                    self.worker_poll_interval_sec = n.clamp(0.005, 0.5);
                }
            }
        }
        if let Ok(v) = env::var("SIMAFREADER_PLAYER_KILL_TIMEOUT_SEC") {
            if let Ok(n) = v.trim().parse::<f64>() {
                if n.is_finite() {
                    self.player_kill_timeout_sec = n.clamp(0.5, 10.0);
                }
            }
        }
        self.normalize();
    }

    pub fn worker_config_payload(&self) -> Value {
        json!({
            "cmd": "config",
            "prefetch_count": self.prefetch_count,
            "speed_min": self.speed_min,
            "speed_max": self.speed_max,
            "kokoro_model_dir": self.kokoro_model_dir,
            "kokoro_model_path": self.kokoro_model_path,
            "kokoro_voices_path": self.kokoro_voices_path,
            "edge_player": self.edge_player,
            "edge_player_args": self.edge_player_args,
            "poll_interval_sec": self.worker_poll_interval_sec,
            "player_kill_timeout_sec": self.player_kill_timeout_sec,
        })
    }
}

pub fn round_step(value: f64, step: f64) -> f64 {
    if step <= 0.0 || !step.is_finite() {
        return value;
    }
    let precision = format!("{}", step)
        .split('.')
        .nth(1)
        .map(|s| s.len())
        .unwrap_or(1)
        .max(1);
    let factor = 10_f64.powi(precision as i32);
    (value * factor).round() / factor
}

/// Last-resort state directory when neither XDG nor HOME is set: a per-user
/// directory under the system temp directory, so we never write state files
/// into the process working directory.
pub fn temp_state_dir(app: &str) -> PathBuf {
    let uid = unsafe { libc::getuid() };
    env::temp_dir().join(format!("{app}-{uid}"))
}

pub fn resolve_config_dir() -> PathBuf {
    if let Ok(v) = env::var("SIMAFREADER_CONFIG_DIR") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(v) = env::var("XDG_CONFIG_HOME") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join("simafreader");
        }
    }
    match env::var("HOME") {
        Ok(home) if !home.trim().is_empty() => {
            PathBuf::from(home).join(".config").join("simafreader")
        }
        _ => temp_state_dir("simafreader-config"),
    }
}

pub fn load_settings(dir: &Path) -> (Settings, Option<String>) {
    let path = dir.join("config.json");
    let mut settings = Settings::default();
    let mut warning = None;
    if let Ok(raw) = fs::read_to_string(&path) {
        match serde_json::from_str::<Settings>(&raw) {
            Ok(parsed) => settings = parsed,
            Err(_) => {
                warning = Some("Config: Invalid config.json (using defaults)".to_string());
            }
        }
    }
    settings.apply_env();
    (settings, warning)
}

pub fn save_settings(dir: &Path, settings: &Settings) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("create dir: {e}"))?;
    let path = dir.join("config.json");
    save_json_atomic(&path, settings)
}

pub fn init_config(dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let path = dir.join("config.json");
    if path.exists() {
        return Err(format!("Refusing to overwrite existing {}", path.display()));
    }
    let settings = Settings::default();
    save_json_atomic(&path, &settings)?;
    Ok(path)
}

pub fn load_progress(dir: &Path) -> BTreeMap<String, usize> {
    let path = dir.join("progress.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<BTreeMap<String, usize>>(&s).ok())
        .unwrap_or_default()
}

pub fn save_progress(dir: &Path, progress: &BTreeMap<String, usize>) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("create dir: {e}"))?;
    let mut pruned = progress.clone();
    while pruned.len() > MAX_PROGRESS_ENTRIES {
        if let Some(first) = pruned.keys().next().cloned() {
            pruned.remove(&first);
        } else {
            break;
        }
    }
    save_json_atomic(&dir.join("progress.json"), &pruned)
}

/// Atomic temp-file + sync + rename write so crashes never leave half-written JSON.
pub fn save_json_atomic<T: Serialize>(target: &Path, value: &T) -> Result<(), String> {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| format!("serialize: {e}"))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("open temp: {e}"))?;
    if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp: {e}"));
    }
    drop(file);
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename: {e}")
    })?;
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Move a corrupt state file aside so recovery stays possible.
pub fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup = path.with_extension(format!("corrupt-{ts}"));
    fs::rename(path, &backup).ok().map(|_| backup)
}
