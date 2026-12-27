use crate::annotations::{
    export_markdown, load_annotations, load_history, make_annotation, resolve_data_dir,
    save_annotations, save_history, slugify, touch_history, Annotation, AnnotationKind,
    HistoryStore,
};
use crate::clipboard::{copy_text, paste_text};
use crate::config::{
    load_progress, round_step, save_progress, save_settings, GraphicsRequest, Settings,
};
use crate::graphics::{
    encode_iterm2, encode_kitty, encode_sixel, fit_cell_box, half_block_grid, kitty_delete_all,
    resolve_graphics, wrap_for_multiplexer, GraphicsBackend, GraphicsResolution, ImageCache,
};
use crate::layout::{layout_block, slice_cols, str_width, truncate_cols, LayoutRow};
use crate::model::{block_text, next_speakable_index, Block, DocumentFormat, ParsedDocument};
use crate::paged::{load_page_window, open_djvu, open_pdf};
use crate::tts::{resolve_python, TtsEvent, TtsWorker};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers,
    MouseEvent, MouseEventKind,
};
use crossterm::queue;
use crossterm::style::{
    Attribute, Color, Print, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, size, Clear, ClearType, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{stdout, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Search { backward: bool },
    Command,
    NotePrompt,
    PagePrompt,
    Select,
    Toc,
    Annotations,
    History,
    Settings,
    Help,
    Picture,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LayoutCacheKey {
    width: usize,
    justify: bool,
    picture_mode: u8,
}

pub struct App {
    pub doc: ParsedDocument,
    pub texts: Vec<String>,
    pub settings: Settings,
    config_dir: PathBuf,
    data_dir: PathBuf,
    progress: BTreeMap<String, usize>,
    annotations: Vec<Annotation>,
    history: HistoryStore,
    graphics: GraphicsResolution,
    images: ImageCache,

    cursor: usize,
    scroll_row: usize,
    h_offset: usize,
    pending_count: String,
    pending_g: bool,
    jump_stack: Vec<usize>,
    select_anchor: usize,

    mode: Mode,
    input_buf: String,
    search_query: String,
    search_matches: Vec<usize>,
    search_idx: Option<usize>,
    search_restore_cursor: usize,

    list_cursor: usize,
    help_scroll: usize,
    zen: bool,
    quitting: bool,

    notice: Option<String>,
    error: Option<String>,

    playing: bool,
    job_id: u64,
    worker: TtsWorker,
    tts_rx: Receiver<TtsEvent>,
    worker_stopped: bool,

    layout_cache_key: LayoutCacheKey,
    layout_cache: HashMap<usize, Vec<LayoutRow>>,
    last_row_blocks: Vec<Option<usize>>,
    picture_sent_native: bool,
    term_w: usize,
    term_h: usize,
    dirty: bool,
}

impl App {
    pub fn new(
        doc: ParsedDocument,
        settings: Settings,
        config_dir: PathBuf,
        startup_warning: Option<String>,
        zen: bool,
    ) -> Self {
        let data_dir = resolve_data_dir();
        let progress = load_progress(&config_dir);
        let (annotations, anno_corrupt) = load_annotations(&data_dir);
        let history = load_history(&data_dir);
        let graphics = resolve_graphics(settings.graphics);
        let epub_path = (doc.format == DocumentFormat::Epub).then(|| doc.path.clone());
        let images = ImageCache::new(epub_path, 16);
        let texts: Vec<String> = doc.blocks.iter().map(|b| block_text(&b.block)).collect();
        let start_cursor = progress
            .get(&doc.path)
            .copied()
            .unwrap_or(0)
            .min(texts.len().saturating_sub(1));

        let (tx, rx) = mpsc::channel();
        let python = resolve_python();
        let worker = TtsWorker::new(python, tx);

        let mut notice = startup_warning;
        if let Some((first, last)) = doc.loaded_range {
            if let Some(total) = doc.page_count {
                if last < total {
                    notice = Some(format!(
                        "Partial load: pages {first}-{last} of {total} (:loadall for full doc)"
                    ));
                }
            }
        }
        if anno_corrupt && notice.is_none() {
            notice = Some("Corrupt annotations.json moved aside".to_string());
        }

        let (tw, th) = size().unwrap_or((80, 24));
        let layout_cache_key = LayoutCacheKey {
            width: 0,
            justify: settings.justify,
            picture_mode: settings.pictures as u8,
        };

        Self {
            doc,
            texts,
            settings,
            config_dir,
            data_dir,
            progress,
            annotations,
            history,
            graphics,
            images,
            cursor: start_cursor,
            scroll_row: 0,
            h_offset: 0,
            pending_count: String::new(),
            pending_g: false,
            jump_stack: Vec::new(),
            select_anchor: 0,
            mode: Mode::Normal,
            input_buf: String::new(),
            search_query: String::new(),
            search_matches: Vec::new(),
            search_idx: None,
            search_restore_cursor: 0,
            list_cursor: 0,
            help_scroll: 0,
            zen,
            quitting: false,
            notice,
            error: None,
            playing: false,
            job_id: 0,
            worker,
            tts_rx: rx,
            worker_stopped: false,
            layout_cache_key,
            layout_cache: HashMap::new(),
            last_row_blocks: Vec::new(),
            picture_sent_native: false,
            term_w: tw as usize,
            term_h: th as usize,
            dirty: true,
        }
    }

    pub fn run(&mut self) -> Result<(), String> {
        enable_raw_mode().map_err(|e| e.to_string())?;
        let mut out = stdout();
        queue!(out, EnterAlternateScreen, EnableMouseCapture, Hide).map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())?;

        // Ensure terminal is restored even on panic.
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = disable_raw_mode();
            let mut o = stdout();
            let _ = queue!(
                o,
                Show,
                DisableMouseCapture,
                ResetColor,
                LeaveAlternateScreen
            );
            let _ = o.flush();
            prev_hook(info);
        }));

        // Spawn optional TTS sidecar after terminal is active.
        if !self.worker.start(&self.settings) {
            self.error = Some(format!(
                "TTS unavailable: {} not found. Install the sidecar with: uv run https://raw.githubusercontent.com/fubaris42/simafreader-rs/refs/heads/main/setup_tts.py",
                self.worker.python()
            ));
        }

        let res = self.event_loop();

        self.worker.shutdown();
        self.clear_native_picture();
        self.persist_progress();
        let _ = disable_raw_mode();
        let mut o = stdout();
        let _ = queue!(
            o,
            Show,
            DisableMouseCapture,
            ResetColor,
            LeaveAlternateScreen
        );
        let _ = o.flush();
        res
    }

    fn event_loop(&mut self) -> Result<(), String> {
        while !self.quitting {
            self.drain_tts_events();
            if self.dirty {
                self.render()?;
                self.dirty = false;
            }
            if event::poll(Duration::from_millis(50)).map_err(|e| e.to_string())? {
                match event::read().map_err(|e| e.to_string())? {
                    Event::Key(key) => {
                        self.handle_key(key);
                        self.dirty = true;
                    }
                    Event::Mouse(mouse) => {
                        self.handle_mouse(mouse);
                        self.dirty = true;
                    }
                    Event::Resize(w, h) => {
                        self.term_w = w as usize;
                        self.term_h = h as usize;
                        self.picture_sent_native = false;
                        self.layout_cache.clear();
                        self.dirty = true;
                    }
                    Event::Paste(text) => {
                        if matches!(
                            self.mode,
                            Mode::Search { .. }
                                | Mode::Command
                                | Mode::NotePrompt
                                | Mode::PagePrompt
                        ) {
                            self.input_buf.push_str(&text.replace('\n', " "));
                            if matches!(self.mode, Mode::Search { .. }) {
                                self.update_search_live();
                            }
                        } else if self.mode == Mode::Normal {
                            self.search_restore_cursor = self.cursor;
                            self.mode = Mode::Search { backward: false };
                            self.input_buf = text.replace('\n', " ");
                            self.update_search_live();
                        }
                        self.dirty = true;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn drain_tts_events(&mut self) {
        while let Ok(ev) = self.tts_rx.try_recv() {
            match ev {
                TtsEvent::Done { id } if id == self.job_id => {
                    if self.settings.auto_advance && self.mode == Mode::Normal {
                        if let Some(next) = next_speakable_index(&self.texts, self.cursor + 1) {
                            self.cursor = next;
                            self.persist_progress();
                            self.play_cursor("advance");
                        } else {
                            self.playing = false;
                        }
                    } else {
                        self.playing = false;
                    }
                    self.dirty = true;
                }
                TtsEvent::Error { id, message } => {
                    if id.is_none() || id == Some(self.job_id) {
                        if self.playing || id == Some(self.job_id) {
                            self.playing = false;
                            self.job_id += 1;
                        }
                        self.error = Some(format!("TTS: {message}"));
                        self.dirty = true;
                    }
                }
                TtsEvent::Exited => {
                    if !self.quitting {
                        self.worker_stopped = true;
                        if self.playing {
                            self.playing = false;
                            self.error = Some("TTS worker stopped unexpectedly".to_string());
                        }
                        self.dirty = true;
                    }
                }
                TtsEvent::Oversized => {
                    self.error = Some("TTS worker sent oversized output".to_string());
                    self.dirty = true;
                }
                _ => {}
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quitting = true;
            return;
        }
        match self.mode {
            Mode::Normal => self.handle_normal_key(key),
            Mode::Select => self.handle_select_key(key),
            Mode::Search { .. } | Mode::Command | Mode::NotePrompt | Mode::PagePrompt => {
                self.handle_prompt_key(key)
            }
            Mode::Toc => self.handle_toc_key(key),
            Mode::Annotations => self.handle_annotations_key(key),
            Mode::History => self.handle_history_key(key),
            Mode::Settings => self.handle_settings_key(key),
            Mode::Help => self.handle_help_key(key),
            Mode::Picture => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter | KeyCode::Char(' ')
                ) {
                    self.clear_native_picture();
                    self.mode = Mode::Normal;
                }
            }
        }
    }

    fn take_count(&mut self) -> usize {
        if self.pending_count.is_empty() {
            1
        } else {
            let n = self.pending_count.parse::<usize>().unwrap_or(1).max(1);
            self.pending_count.clear();
            n
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('d') => {
                    self.pending_g = false;
                    self.pending_count.clear();
                    self.move_cursor(self.settings.jump_size as isize);
                }
                KeyCode::Char('u') => {
                    self.pending_g = false;
                    self.pending_count.clear();
                    self.move_cursor(-(self.settings.jump_size as isize));
                }
                KeyCode::Char('f') => {
                    self.search_restore_cursor = self.cursor;
                    self.mode = Mode::Search { backward: false };
                    self.input_buf.clear();
                }
                KeyCode::Char('v') => {
                    if let Some(pasted) = paste_text() {
                        self.search_restore_cursor = self.cursor;
                        self.mode = Mode::Search { backward: false };
                        self.input_buf = pasted.replace('\n', " ");
                        self.update_search_live();
                    }
                }
                _ => {}
            }
            return;
        }

        if let KeyCode::Char(d) = key.code {
            if d.is_ascii_digit() && !(d == '0' && self.pending_count.is_empty()) {
                self.pending_count.push(d);
                return;
            }
        }

        match key.code {
            KeyCode::Char('g') => {
                if self.pending_g {
                    self.pending_g = false;
                    let target = if self.pending_count.is_empty() {
                        0
                    } else {
                        self.take_count().saturating_sub(1)
                    };
                    self.jump_to(target);
                } else {
                    self.pending_g = true;
                }
                return;
            }
            KeyCode::Char('?') if self.pending_g => {
                self.pending_g = false;
                self.pending_count.clear();
                self.help_scroll = 0;
                self.mode = Mode::Help;
                return;
            }
            KeyCode::Char('d') if self.pending_g => {
                self.pending_g = false;
                self.pending_count.clear();
                if let Some(prev) = self.jump_stack.pop() {
                    self.cursor = prev.min(self.texts.len().saturating_sub(1));
                    self.h_offset = 0;
                }
                return;
            }
            _ => self.pending_g = false,
        }

        match key.code {
            KeyCode::Char('q') => self.quitting = true,
            KeyCode::Char('j') | KeyCode::Down => {
                let n = self.take_count() as isize;
                self.move_cursor(n);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let n = self.take_count() as isize;
                self.move_cursor(-n);
            }
            KeyCode::Char('h') | KeyCode::Left => {
                let n = self.take_count();
                self.h_offset = self.h_offset.saturating_sub(n * 4);
            }
            KeyCode::Char('l') | KeyCode::Right => {
                let n = self.take_count();
                self.h_offset = self.h_offset.saturating_add(n * 4);
            }
            KeyCode::Char('G') => {
                if self.pending_count.is_empty() {
                    if let (Some((_, last)), Some(total)) =
                        (self.doc.loaded_range, self.doc.page_count)
                    {
                        if last < total {
                            self.jump_to_page(total);
                            return;
                        }
                    }
                    self.jump_to(self.texts.len().saturating_sub(1));
                } else {
                    let n = self.take_count().saturating_sub(1);
                    self.jump_to(n);
                }
            }
            KeyCode::Char('/') => {
                self.search_restore_cursor = self.cursor;
                self.mode = Mode::Search { backward: false };
                self.input_buf.clear();
            }
            KeyCode::Char('?') => {
                self.search_restore_cursor = self.cursor;
                self.mode = Mode::Search { backward: true };
                self.input_buf.clear();
            }
            KeyCode::Char('n') => self.step_search(true),
            KeyCode::Char('N') => self.step_search(false),
            KeyCode::Esc => {
                self.pending_count.clear();
                self.search_query.clear();
                self.search_matches.clear();
                self.search_idx = None;
                self.notice = None;
            }
            KeyCode::Char('v') | KeyCode::Char('V') => {
                self.select_anchor = self.cursor;
                self.mode = Mode::Select;
            }
            KeyCode::Char('y') => {
                if let Some(t) = self.texts.get(self.cursor) {
                    self.do_copy(t.clone());
                }
            }
            KeyCode::Char('p') => {
                self.settings.pictures = self.settings.pictures.toggle();
                self.layout_cache.clear();
                self.notice = Some(format!("Pictures: {}", self.settings.pictures.as_str()));
                let _ = save_settings(&self.config_dir, &self.settings);
            }
            KeyCode::Enter => {
                if matches!(
                    self.doc.blocks.get(self.cursor).map(|b| &b.block),
                    Some(Block::Image { .. })
                ) {
                    self.picture_sent_native = false;
                    self.mode = Mode::Picture;
                }
            }
            KeyCode::Char('b') => self.toggle_bookmark(),
            KeyCode::Char('H') => self.add_highlight(self.cursor, self.cursor),
            KeyCode::Char('A') => {
                self.list_cursor = 0;
                self.mode = Mode::Annotations;
            }
            KeyCode::Char('t') => {
                self.list_cursor = self
                    .doc
                    .toc
                    .iter()
                    .rposition(|e| e.start_block <= self.cursor)
                    .unwrap_or(0);
                self.mode = Mode::Toc;
            }
            KeyCode::Char('z') => {
                self.zen = !self.zen;
                self.notice = Some(
                    if self.zen {
                        "Zen mode on"
                    } else {
                        "Zen mode off"
                    }
                    .to_string(),
                );
            }
            KeyCode::Char('s') => {
                self.list_cursor = 0;
                self.mode = Mode::Settings;
            }
            KeyCode::Char(':') => {
                self.mode = Mode::Command;
                self.input_buf.clear();
            }
            KeyCode::Char(' ') => {
                if self.playing {
                    self.stop_playback();
                    self.notice = None;
                } else {
                    self.play_cursor("user");
                }
            }
            _ => {}
        }
    }

    fn handle_select_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('v') | KeyCode::Char('V') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => self.move_cursor(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_cursor(-1),
            KeyCode::Char('g') => self.cursor = 0,
            KeyCode::Char('G') => self.cursor = self.texts.len().saturating_sub(1),
            KeyCode::Char('y') | KeyCode::Enter => {
                let (lo, hi) = (
                    self.select_anchor.min(self.cursor),
                    self.select_anchor.max(self.cursor),
                );
                let text = self.texts[lo..=hi.min(self.texts.len().saturating_sub(1))].join("\n\n");
                self.do_copy(text);
                self.mode = Mode::Normal;
            }
            KeyCode::Char('H') => {
                let (lo, hi) = (
                    self.select_anchor.min(self.cursor),
                    self.select_anchor.max(self.cursor),
                );
                self.add_highlight(lo, hi);
                self.mode = Mode::Normal;
            }
            _ => {}
        }
    }

    fn handle_prompt_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                if matches!(self.mode, Mode::Search { .. }) {
                    self.cursor = self.search_restore_cursor;
                    self.search_query.clear();
                    self.search_matches.clear();
                    self.search_idx = None;
                }
                self.input_buf.clear();
                self.mode = Mode::Normal;
            }
            KeyCode::Backspace => {
                self.input_buf.pop();
                if matches!(self.mode, Mode::Search { .. }) {
                    self.update_search_live();
                }
            }
            KeyCode::Enter => {
                let mode = self.mode;
                let input = std::mem::take(&mut self.input_buf);
                self.mode = Mode::Normal;
                match mode {
                    Mode::Search { .. } => {
                        self.search_query = input;
                        self.recompute_search(false);
                    }
                    Mode::Command => self.run_command(&input),
                    Mode::NotePrompt => {
                        if !input.trim().is_empty() {
                            self.add_note(input.trim().to_string());
                        }
                    }
                    Mode::PagePrompt => {
                        if let Ok(p) = input.trim().parse::<usize>() {
                            self.jump_to_page(p);
                        }
                    }
                    _ => {}
                }
            }
            KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(pasted) = paste_text() {
                    self.input_buf.push_str(&pasted.replace('\n', " "));
                    if matches!(self.mode, Mode::Search { .. }) {
                        self.update_search_live();
                    }
                }
            }
            KeyCode::Char(c) => {
                self.input_buf.push(c);
                if matches!(self.mode, Mode::Search { .. }) {
                    self.update_search_live();
                }
            }
            _ => {}
        }
    }

    fn handle_toc_key(&mut self, key: KeyEvent) {
        let len = self.doc.toc.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('t') | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => {
                if len > 0 {
                    self.list_cursor = (self.list_cursor + 1).min(len - 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.list_cursor = self.list_cursor.saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some(entry) = self.doc.toc.get(self.list_cursor) {
                    let target = entry.start_block;
                    self.jump_to(target);
                }
                self.mode = Mode::Normal;
            }
            _ => {}
        }
    }

    fn handle_annotations_key(&mut self, key: KeyEvent) {
        let book_indices: Vec<usize> = self
            .annotations
            .iter()
            .enumerate()
            .filter(|(_, a)| a.book_path == self.doc.path)
            .map(|(i, _)| i)
            .collect();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => {
                if !book_indices.is_empty() {
                    self.list_cursor = (self.list_cursor + 1).min(book_indices.len() - 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.list_cursor = self.list_cursor.saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some(&idx) = book_indices.get(self.list_cursor) {
                    let target = self.annotations[idx].block_index;
                    self.jump_to(target);
                }
                self.mode = Mode::Normal;
            }
            KeyCode::Char('d') => {
                if let Some(&idx) = book_indices.get(self.list_cursor) {
                    self.annotations.remove(idx);
                    let _ = save_annotations(&self.data_dir, &self.annotations);
                    self.list_cursor = self.list_cursor.saturating_sub(1);
                    self.notice = Some("Annotation deleted".to_string());
                }
            }
            KeyCode::Char('e') => {
                self.export_annotations(None, false);
            }
            _ => {}
        }
    }

    fn handle_history_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => {
                if !self.history.global.is_empty() {
                    self.list_cursor = (self.list_cursor + 1).min(self.history.global.len() - 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.list_cursor = self.list_cursor.saturating_sub(1);
            }
            _ => {}
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        const ROWS: usize = 8;
        match key.code {
            KeyCode::Esc | KeyCode::Char('s') | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => self.list_cursor = (self.list_cursor + 1) % ROWS,
            KeyCode::Char('k') | KeyCode::Up => {
                self.list_cursor = (self.list_cursor + ROWS - 1) % ROWS
            }
            KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter => {
                self.adjust_setting(self.list_cursor, 1)
            }
            KeyCode::Char('h') | KeyCode::Left => self.adjust_setting(self.list_cursor, -1),
            _ => {}
        }
    }

    fn adjust_setting(&mut self, row: usize, dir: i32) {
        match row {
            0 => {
                self.settings.engine = self.settings.engine.toggle();
                let voices = self.settings.voices_for(self.settings.engine);
                if let Some(first) = voices.first() {
                    self.settings.voice = first.clone();
                }
            }
            1 => {
                let voices = self.settings.voices_for(self.settings.engine);
                if !voices.is_empty() {
                    let cur = voices
                        .iter()
                        .position(|v| v == &self.settings.voice)
                        .unwrap_or(0);
                    let next = (cur as i32 + dir).rem_euclid(voices.len() as i32) as usize;
                    self.settings.voice = voices[next].clone();
                }
            }
            2 => {
                let next = self.settings.speed + (dir as f64) * self.settings.speed_step;
                self.settings.speed = round_step(
                    next.clamp(self.settings.speed_min, self.settings.speed_max),
                    self.settings.speed_step,
                );
            }
            3 => self.settings.auto_advance = !self.settings.auto_advance,
            4 => {
                let next = (self.settings.prefetch_count as i32 + dir).clamp(0, 5) as usize;
                self.settings.prefetch_count = next;
                let _ = self.worker.send(&self.settings.worker_config_payload());
            }
            5 => {
                self.settings.pictures = self.settings.pictures.toggle();
                self.layout_cache.clear();
            }
            6 => {
                self.settings.justify = !self.settings.justify;
                self.layout_cache.clear();
            }
            7 => {
                let next = (self.settings.margin as i32 + dir).clamp(0, 8) as usize;
                self.settings.margin = next;
                self.layout_cache.clear();
            }
            _ => {}
        }
        if let Err(e) = save_settings(&self.config_dir, &self.settings) {
            self.error = Some(format!("Save config failed: {e}"));
        }
    }

    fn handle_help_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => self.help_scroll += 1,
            KeyCode::Char('k') | KeyCode::Up => {
                self.help_scroll = self.help_scroll.saturating_sub(1)
            }
            _ => {}
        }
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::ScrollDown => match self.mode {
                Mode::Normal | Mode::Select => self.move_cursor(3),
                Mode::Toc | Mode::Annotations | Mode::History => self.list_cursor += 1,
                Mode::Help => self.help_scroll += 1,
                _ => {}
            },
            MouseEventKind::ScrollUp => match self.mode {
                Mode::Normal | Mode::Select => self.move_cursor(-3),
                Mode::Toc | Mode::Annotations | Mode::History => {
                    self.list_cursor = self.list_cursor.saturating_sub(1);
                }
                Mode::Help => self.help_scroll = self.help_scroll.saturating_sub(1),
                _ => {}
            },
            MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                if self.mode == Mode::Picture {
                    self.clear_native_picture();
                    self.mode = Mode::Normal;
                    return;
                }
                if self.mode == Mode::Toc {
                    let row = mouse.row as usize;
                    if row >= 2 {
                        let idx = row - 2;
                        if let Some(entry) = self.doc.toc.get(idx) {
                            let target = entry.start_block;
                            self.jump_to(target);
                            self.mode = Mode::Normal;
                        }
                    }
                    return;
                }
                if self.mode == Mode::Normal && self.settings.click_to_jump {
                    let row = mouse.row as usize;
                    if let Some(Some(bidx)) = self.last_row_blocks.get(row) {
                        self.cursor = *bidx;
                        if matches!(
                            self.doc.blocks.get(self.cursor).map(|b| &b.block),
                            Some(Block::Image { .. })
                        ) {
                            self.picture_sent_native = false;
                            self.mode = Mode::Picture;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn run_command(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut parts = trimmed.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        let rest = parts.collect::<Vec<_>>();
        match cmd {
            "q" | "quit" => self.quitting = true,
            "help" => {
                self.help_scroll = 0;
                self.mode = Mode::Help;
            }
            "toc" => {
                self.list_cursor = self
                    .doc
                    .toc
                    .iter()
                    .rposition(|e| e.start_block <= self.cursor)
                    .unwrap_or(0);
                self.mode = Mode::Toc;
            }
            "annotations" | "anno" => {
                self.list_cursor = 0;
                self.mode = Mode::Annotations;
            }
            "history" => {
                self.list_cursor = 0;
                self.mode = Mode::History;
            }
            "bookmark" => self.toggle_bookmark(),
            "highlight" => self.add_highlight(self.cursor, self.cursor),
            "note" => {
                if rest.is_empty() {
                    self.input_buf.clear();
                    self.mode = Mode::NotePrompt;
                } else {
                    self.add_note(rest.join(" "));
                }
            }
            "export" => {
                let hide = rest.contains(&"--hidden");
                let path = rest.iter().find(|&&a| a != "--hidden").copied();
                self.export_annotations(path, hide);
            }
            "zen" => {
                self.zen = !self.zen;
                self.notice = Some(
                    if self.zen {
                        "Zen mode on"
                    } else {
                        "Zen mode off"
                    }
                    .to_string(),
                );
            }
            "justify" => {
                self.settings.justify = !self.settings.justify;
                self.layout_cache.clear();
                self.notice = Some(format!(
                    "Justify: {}",
                    if self.settings.justify { "on" } else { "off" }
                ));
                let _ = save_settings(&self.config_dir, &self.settings);
            }
            "margin+" => {
                self.settings.margin = (self.settings.margin + 1).min(8);
                self.layout_cache.clear();
                self.notice = Some(format!("Margin: {}", self.settings.margin));
                let _ = save_settings(&self.config_dir, &self.settings);
            }
            "margin-" => {
                self.settings.margin = self.settings.margin.saturating_sub(1);
                self.layout_cache.clear();
                self.notice = Some(format!("Margin: {}", self.settings.margin));
                let _ = save_settings(&self.config_dir, &self.settings);
            }
            "margin" => {
                if let Some(Ok(n)) = rest.first().map(|s| s.parse::<usize>()) {
                    self.settings.margin = n.min(8);
                    self.layout_cache.clear();
                    self.notice = Some(format!("Margin: {}", self.settings.margin));
                    let _ = save_settings(&self.config_dir, &self.settings);
                } else {
                    self.notice = Some(format!(
                        "Margin: {} (use :margin 0-8)",
                        self.settings.margin
                    ));
                }
            }
            "graphics" => {
                if let Some(arg) = rest.first() {
                    if let Some(req) = GraphicsRequest::parse(arg) {
                        self.settings.graphics = req;
                        self.graphics = resolve_graphics(req);
                        self.notice = Some(format!(
                            "Graphics: {} ({})",
                            self.graphics.backend.as_str(),
                            self.graphics.reason
                        ));
                        let _ = save_settings(&self.config_dir, &self.settings);
                    } else {
                        self.error = Some(format!("Unknown graphics backend: {arg}"));
                    }
                } else {
                    self.notice = Some(format!(
                        "Graphics: {} ({})",
                        self.graphics.backend.as_str(),
                        self.graphics.reason
                    ));
                }
            }
            "page" => {
                if let Some(Ok(p)) = rest.first().map(|s| s.parse::<usize>()) {
                    self.jump_to_page(p);
                } else {
                    self.input_buf.clear();
                    self.mode = Mode::PagePrompt;
                }
            }
            "loadmore" => {
                if let (Some((_, last)), Some(total)) = (self.doc.loaded_range, self.doc.page_count)
                {
                    if last < total {
                        self.jump_to_page((last + 1).min(total));
                    } else {
                        self.notice = Some("Already at end of document".to_string());
                    }
                }
            }
            "loadall" => self.load_full_paged(),
            "jumpback" => {
                if let Some(prev) = self.jump_stack.pop() {
                    self.cursor = prev.min(self.texts.len().saturating_sub(1));
                }
            }
            "search" => {
                self.search_query = rest.join(" ");
                self.recompute_search(false);
            }
            "settings" => {
                self.list_cursor = 0;
                self.mode = Mode::Settings;
            }
            _ => self.error = Some(format!("Unknown command: :{cmd}")),
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        if self.texts.is_empty() {
            return;
        }
        let target = self.cursor as isize + delta;
        if target >= self.texts.len() as isize {
            if let (Some((_, last)), Some(total)) = (self.doc.loaded_range, self.doc.page_count) {
                if last < total {
                    self.jump_to_page(last + 1);
                    return;
                }
            }
        } else if target < 0 {
            if let Some((first, _)) = self.doc.loaded_range {
                if first > 1 {
                    self.jump_to_page(first - 1);
                    return;
                }
            }
        }
        self.cursor = target.clamp(0, self.texts.len().saturating_sub(1) as isize) as usize;
        self.h_offset = 0;
    }

    fn jump_to(&mut self, target: usize) {
        if self.texts.is_empty() {
            return;
        }
        let clamped = target.min(self.texts.len() - 1);
        if clamped != self.cursor {
            self.jump_stack.push(self.cursor);
            if self.jump_stack.len() > 64 {
                self.jump_stack.remove(0);
            }
            self.cursor = clamped;
            self.h_offset = 0;
        }
    }

    fn jump_to_page(&mut self, page: usize) {
        if !matches!(self.doc.format, DocumentFormat::Pdf | DocumentFormat::Djvu) {
            self.notice = Some("Not a paged document".to_string());
            return;
        }
        let total = self.doc.page_count.unwrap_or(page.max(1));
        let target = page.clamp(1, total);
        if let Some((first, last)) = self.doc.loaded_range {
            if target < first || target > last {
                match load_page_window(
                    Path::new(&self.doc.path),
                    self.doc.format,
                    target,
                    total,
                    &self.settings,
                ) {
                    Ok(new_doc) => {
                        self.doc = new_doc;
                        self.texts = self
                            .doc
                            .blocks
                            .iter()
                            .map(|b| block_text(&b.block))
                            .collect();
                        self.layout_cache.clear();
                        let range = self.doc.loaded_range.unwrap_or((target, target));
                        self.notice =
                            Some(format!("Loaded pages {}-{} of {total}", range.0, range.1));
                    }
                    Err(e) => {
                        self.error = Some(e);
                        return;
                    }
                }
            }
        }
        if let Some(ch) = self
            .doc
            .chapters
            .iter()
            .find(|c| c.title == format!("Page {target}"))
        {
            self.jump_to(ch.start_block);
        }
    }

    fn load_full_paged(&mut self) {
        let path = PathBuf::from(&self.doc.path);
        let res = match self.doc.format {
            DocumentFormat::Pdf => open_pdf(&path, &self.settings, true),
            DocumentFormat::Djvu => open_djvu(&path, &self.settings, true),
            _ => {
                self.notice = Some("Full document already loaded".to_string());
                return;
            }
        };
        match res {
            Ok(doc) => {
                self.doc = doc;
                self.texts = self
                    .doc
                    .blocks
                    .iter()
                    .map(|b| block_text(&b.block))
                    .collect();
                self.layout_cache.clear();
                self.cursor = self.cursor.min(self.texts.len().saturating_sub(1));
                self.notice = Some("Full document loaded".to_string());
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn update_search_live(&mut self) {
        self.search_query = self.input_buf.clone();
        self.recompute_search(matches!(self.mode, Mode::Search { backward: true }));
    }

    fn recompute_search(&mut self, backward: bool) {
        self.search_matches.clear();
        self.search_idx = None;
        let q = self.search_query.to_ascii_lowercase();
        if q.is_empty() {
            return;
        }
        for (i, t) in self.texts.iter().enumerate() {
            if t.to_ascii_lowercase().contains(&q) {
                self.search_matches.push(i);
            }
        }
        if let Some(first) = if backward {
            self.search_matches
                .iter()
                .rposition(|&i| i <= self.cursor)
                .or(Some(self.search_matches.len().saturating_sub(1)))
        } else {
            self.search_matches
                .iter()
                .position(|&i| i >= self.cursor)
                .or(Some(0))
        } {
            if first < self.search_matches.len() {
                self.search_idx = Some(first);
                self.cursor = self.search_matches[first];
            }
        }
    }

    fn step_search(&mut self, forward: bool) {
        if self.search_matches.is_empty() {
            if !self.search_query.is_empty() {
                self.notice = Some("No matches".to_string());
            }
            return;
        }
        let len = self.search_matches.len();
        let next = match self.search_idx {
            Some(i) if forward => (i + 1) % len,
            Some(i) => (i + len - 1) % len,
            None => 0,
        };
        self.search_idx = Some(next);
        let target = self.search_matches[next];
        self.jump_to(target);
    }

    fn do_copy(&mut self, text: String) {
        match copy_text(&text) {
            Ok(tool) => {
                self.notice = Some(format!("Copied {} chars via {tool}", text.chars().count()))
            }
            Err(e) => self.error = Some(format!("Copy failed: {e}")),
        }
    }

    fn current_percent(&self) -> u8 {
        if self.texts.len() <= 1 {
            return 100;
        }
        ((self.cursor * 100) / (self.texts.len() - 1)).min(100) as u8
    }

    fn toggle_bookmark(&mut self) {
        if let Some(pos) = self.annotations.iter().position(|a| {
            a.book_path == self.doc.path
                && a.block_index == self.cursor
                && a.kind == AnnotationKind::Bookmark
        }) {
            self.annotations.remove(pos);
            self.notice = Some("Bookmark removed".to_string());
        } else {
            let db = self.doc.blocks.get(self.cursor);
            let a = make_annotation(
                &self.doc.path,
                &self.doc.title,
                db.map(|b| b.chapter_title.clone()),
                db.map(|b| b.source.clone())
                    .unwrap_or_else(|| format!("block {}", self.cursor + 1)),
                self.cursor,
                AnnotationKind::Bookmark,
                self.texts.get(self.cursor).map(|s| truncate_cols(s, 120)),
                None,
                Some(self.current_percent()),
            );
            self.annotations.push(a);
            self.notice = Some("Bookmarked".to_string());
        }
        let _ = save_annotations(&self.data_dir, &self.annotations);
    }

    fn add_highlight(&mut self, lo: usize, hi: usize) {
        let hi = hi.min(self.texts.len().saturating_sub(1));
        let lo = lo.min(hi);
        let text = self.texts[lo..=hi].join("\n");
        let db = self.doc.blocks.get(lo);
        let a = make_annotation(
            &self.doc.path,
            &self.doc.title,
            db.map(|b| b.chapter_title.clone()),
            db.map(|b| b.source.clone())
                .unwrap_or_else(|| format!("block {}", lo + 1)),
            lo,
            AnnotationKind::Highlight,
            Some(text),
            None,
            Some(self.current_percent()),
        );
        self.annotations.push(a);
        let _ = save_annotations(&self.data_dir, &self.annotations);
        self.notice = Some("Highlighted".to_string());
    }

    fn add_note(&mut self, note: String) {
        let db = self.doc.blocks.get(self.cursor);
        let a = make_annotation(
            &self.doc.path,
            &self.doc.title,
            db.map(|b| b.chapter_title.clone()),
            db.map(|b| b.source.clone())
                .unwrap_or_else(|| format!("block {}", self.cursor + 1)),
            self.cursor,
            AnnotationKind::Note,
            self.texts.get(self.cursor).map(|s| truncate_cols(s, 120)),
            Some(note),
            Some(self.current_percent()),
        );
        self.annotations.push(a);
        let _ = save_annotations(&self.data_dir, &self.annotations);
        self.notice = Some("Note saved".to_string());
    }

    fn export_annotations(&mut self, path_arg: Option<&str>, hide_notes: bool) {
        let md = export_markdown(&self.annotations, Some(&self.doc.path), hide_notes);
        let target = if let Some(p) = path_arg {
            PathBuf::from(p)
        } else {
            self.data_dir
                .join(format!("{}.annotations.md", slugify(&self.doc.title)))
        };
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&target, md) {
            Ok(()) => self.notice = Some(format!("Exported to {}", target.display())),
            Err(e) => self.error = Some(format!("Export failed: {e}")),
        }
    }

    fn play_cursor(&mut self, reason: &str) {
        let Some(text) = self.texts.get(self.cursor).cloned() else {
            return;
        };
        if !self.worker.alive() {
            self.error = Some(if self.worker.ever_started || self.worker_stopped {
                "TTS worker stopped unexpectedly; restart simafreader".to_string()
            } else {
                format!("TTS unavailable: {} not found (run: uv run https://raw.githubusercontent.com/fubaris42/simafreader-rs/refs/heads/main/setup_tts.py)", self.worker.python())
            });
            return;
        }
        self.job_id += 1;
        let next_texts: Vec<String> = (0..self.settings.prefetch_count)
            .map(|i| {
                self.texts
                    .get(self.cursor + 1 + i)
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let mut lookahead = Vec::new();
        if self.settings.prefetch_count > 0 {
            let mut chars: usize = next_texts.iter().map(|s| s.len()).sum();
            for i in self.settings.prefetch_count..6 {
                if chars >= 1600 {
                    break;
                }
                let Some(t) = self.texts.get(self.cursor + 1 + i) else {
                    break;
                };
                if t.is_empty() {
                    break;
                }
                lookahead.push(t.clone());
                chars += t.len();
            }
        }
        if self.worker.send_play(
            self.job_id,
            &text,
            &next_texts,
            &lookahead,
            &self.settings,
            reason,
        ) {
            self.playing = true;
            if self
                .error
                .as_deref()
                .map(|e| e.starts_with("TTS"))
                .unwrap_or(false)
            {
                self.error = None;
            }
        } else {
            self.error = Some("TTS worker unavailable".to_string());
        }
    }

    fn stop_playback(&mut self) {
        self.job_id += 1;
        self.playing = false;
        self.worker.send_stop();
    }

    fn persist_progress(&mut self) {
        let pct = self.current_percent();
        self.progress.insert(self.doc.path.clone(), self.cursor);
        let _ = save_progress(&self.config_dir, &self.progress);
        touch_history(
            &mut self.history,
            &self.doc.path,
            &self.doc.title,
            self.cursor,
            pct,
        );
        let _ = save_history(&self.data_dir, &self.history);
    }

    fn clear_native_picture(&mut self) {
        if self.picture_sent_native {
            if self.graphics.backend == GraphicsBackend::Kitty {
                let mut o = stdout();
                let seq = wrap_for_multiplexer(kitty_delete_all(), self.graphics.multiplexer);
                let _ = o.write_all(seq.as_bytes());
                let _ = o.flush();
            }
            self.picture_sent_native = false;
        }
    }

    fn get_block_rows(&mut self, bidx: usize, body_w: usize) -> Vec<LayoutRow> {
        let key = LayoutCacheKey {
            width: body_w,
            justify: self.settings.justify,
            picture_mode: self.settings.pictures as u8,
        };
        if key != self.layout_cache_key {
            self.layout_cache.clear();
            self.layout_cache_key = key;
        }
        if let Some(cached) = self.layout_cache.get(&bidx) {
            return cached.clone();
        }
        // Keep layout cache bounded for huge books.
        if self.layout_cache.len() > 256 {
            self.layout_cache.clear();
        }
        let rows = if let Some(db) = self.doc.blocks.get(bidx) {
            layout_block(
                bidx,
                &db.block,
                body_w,
                self.settings.justify,
                self.settings.pictures,
                &mut self.images,
            )
        } else {
            Vec::new()
        };
        self.layout_cache.insert(bidx, rows.clone());
        rows
    }

    fn render(&mut self) -> Result<(), String> {
        let w = self.term_w.max(20);
        let h = self.term_h.max(6);
        let mut out = stdout();
        queue!(out, MoveTo(0, 0), ResetColor).map_err(|e| e.to_string())?;

        if self.mode == Mode::Picture {
            return self.render_picture(&mut out, w, h);
        }
        if self.picture_sent_native {
            self.clear_native_picture();
        }

        let footer_rows = if self.zen { 0 } else { 1 };
        let notice_rows = usize::from(
            !self.zen
                && (self.error.is_some()
                    || self.notice.is_some()
                    || matches!(
                        self.mode,
                        Mode::Search { .. } | Mode::Command | Mode::NotePrompt | Mode::PagePrompt
                    )),
        );
        let body_h = h.saturating_sub(footer_rows + notice_rows).max(1);

        let margin = if self.zen {
            self.settings.margin.max(2).min(w / 6)
        } else {
            self.settings.margin.min(w / 6)
        };
        let gutter = 2usize; // active/bookmark/highlight indicator column
        let body_w = w.saturating_sub(margin * 2 + gutter).max(8);

        // Windowed layout around cursor: only lay out nearby blocks so huge docs stay instant.
        let total_blocks = self.doc.blocks.len();
        let win_start = self.cursor.saturating_sub(32);
        let win_end = (self.cursor + 32).min(total_blocks.saturating_sub(1));

        let mut flat: Vec<LayoutRow> = Vec::new();
        let mut cursor_row_start = 0usize;
        let mut cursor_row_end = 0usize;
        if total_blocks > 0 {
            for bi in win_start..=win_end {
                let is_cur = bi == self.cursor;
                if is_cur {
                    cursor_row_start = flat.len();
                }
                let mut rows = self.get_block_rows(bi, body_w);
                flat.append(&mut rows);
                if is_cur {
                    cursor_row_end = flat.len().saturating_sub(1);
                }
                // Blank spacer line between blocks.
                flat.push(LayoutRow {
                    block_index: bi,
                    spans: Vec::new(),
                });
            }
        }

        // Keep cursor block visible (roughly centered when jumping).
        if cursor_row_start < self.scroll_row || cursor_row_end >= self.scroll_row + body_h {
            self.scroll_row = cursor_row_start.saturating_sub(body_h / 3);
        }
        let max_scroll = flat.len().saturating_sub(body_h);
        if self.scroll_row > max_scroll {
            self.scroll_row = max_scroll;
        }

        let bookmarked: HashSet<usize> = self
            .annotations
            .iter()
            .filter(|a| a.book_path == self.doc.path && a.kind == AnnotationKind::Bookmark)
            .map(|a| a.block_index)
            .collect();
        let highlighted: HashSet<usize> = self
            .annotations
            .iter()
            .filter(|a| a.book_path == self.doc.path && a.kind == AnnotationKind::Highlight)
            .map(|a| a.block_index)
            .collect();
        let sel_range = (self.mode == Mode::Select).then(|| {
            (
                self.select_anchor.min(self.cursor),
                self.select_anchor.max(self.cursor),
            )
        });
        let search_set: HashSet<usize> = self.search_matches.iter().copied().collect();

        self.last_row_blocks.clear();
        for screen_r in 0..body_h {
            queue!(
                out,
                MoveTo(0, screen_r as u16),
                ResetColor,
                Clear(ClearType::CurrentLine)
            )
            .map_err(|e| e.to_string())?;
            let flat_idx = self.scroll_row + screen_r;
            let Some(row) = flat.get(flat_idx) else {
                self.last_row_blocks.push(None);
                continue;
            };
            self.last_row_blocks.push(Some(row.block_index));
            let is_spacer = row.spans.is_empty();
            let is_cur = row.block_index == self.cursor && !is_spacer;
            let is_sel = sel_range
                .map(|(lo, hi)| row.block_index >= lo && row.block_index <= hi)
                .unwrap_or(false);
            let is_bm = bookmarked.contains(&row.block_index);
            let is_hl = highlighted.contains(&row.block_index);
            let is_match = search_set.contains(&row.block_index);

            if margin > 0 {
                queue!(out, Print(" ".repeat(margin))).map_err(|e| e.to_string())?;
            }
            let marker = if is_cur {
                if self.playing {
                    "▸ "
                } else {
                    "▌ "
                }
            } else if is_bm && !is_spacer {
                "• "
            } else if is_hl && !is_spacer {
                "│ "
            } else {
                "  "
            };
            if is_cur {
                queue!(
                    out,
                    SetAttribute(Attribute::Bold),
                    Print(marker),
                    SetAttribute(Attribute::Reset)
                )
                .map_err(|e| e.to_string())?;
            } else {
                queue!(
                    out,
                    SetAttribute(Attribute::Dim),
                    Print(marker),
                    SetAttribute(Attribute::Reset)
                )
                .map_err(|e| e.to_string())?;
            }

            if is_spacer {
                continue;
            }
            if is_sel {
                queue!(out, SetAttribute(Attribute::Reverse)).map_err(|e| e.to_string())?;
            } else if is_hl || is_match {
                queue!(out, SetAttribute(Attribute::Underlined)).map_err(|e| e.to_string())?;
            }

            // Emit spans with optional horizontal scroll.
            let mut skipped = 0usize;
            let mut printed = 0usize;
            for sp in &row.spans {
                let sp_w = str_width(&sp.text);
                if skipped + sp_w <= self.h_offset {
                    skipped += sp_w;
                    continue;
                }
                let local_start = self.h_offset.saturating_sub(skipped);
                let avail = body_w.saturating_sub(printed);
                if avail == 0 {
                    break;
                }
                let chunk = if local_start == 0 && sp_w <= avail {
                    sp.text.clone()
                } else {
                    slice_cols(&sp.text, local_start, avail)
                };
                if !chunk.is_empty() {
                    if let Some((r, g, b)) = sp.rgb_fg {
                        queue!(out, SetForegroundColor(Color::Rgb { r, g, b }))
                            .map_err(|e| e.to_string())?;
                    }
                    if let Some((r, g, b)) = sp.rgb_bg {
                        queue!(out, SetBackgroundColor(Color::Rgb { r, g, b }))
                            .map_err(|e| e.to_string())?;
                    }
                    if sp.style.bold {
                        queue!(out, SetAttribute(Attribute::Bold)).map_err(|e| e.to_string())?;
                    }
                    if sp.style.italic {
                        queue!(out, SetAttribute(Attribute::Italic)).map_err(|e| e.to_string())?;
                    }
                    if sp.style.underline {
                        queue!(out, SetAttribute(Attribute::Underlined))
                            .map_err(|e| e.to_string())?;
                    }
                    if sp.style.strike {
                        queue!(out, SetAttribute(Attribute::CrossedOut))
                            .map_err(|e| e.to_string())?;
                    }
                    if sp.style.dim {
                        queue!(out, SetAttribute(Attribute::Dim)).map_err(|e| e.to_string())?;
                    }
                    queue!(out, Print(&chunk)).map_err(|e| e.to_string())?;
                    queue!(out, ResetColor, SetAttribute(Attribute::Reset))
                        .map_err(|e| e.to_string())?;
                    if is_sel {
                        queue!(out, SetAttribute(Attribute::Reverse)).map_err(|e| e.to_string())?;
                    } else if is_hl || is_match {
                        queue!(out, SetAttribute(Attribute::Underlined))
                            .map_err(|e| e.to_string())?;
                    }
                    printed += str_width(&chunk);
                }
                skipped += sp_w;
            }
            queue!(out, ResetColor, SetAttribute(Attribute::Reset)).map_err(|e| e.to_string())?;
        }

        // Draw overlays cleanly over the body area.
        match self.mode {
            Mode::Toc => self.render_list_modal(
                &mut out,
                w,
                body_h,
                "Table of Contents (Enter jump, Esc close)",
                &self
                    .doc
                    .toc
                    .iter()
                    .map(|e| format!("{}{}", "  ".repeat(e.level.min(4)), e.title))
                    .collect::<Vec<_>>(),
            )?,
            Mode::Annotations => {
                let items: Vec<String> = self
                    .annotations
                    .iter()
                    .filter(|a| a.book_path == self.doc.path)
                    .map(|a| {
                        let tag = match a.kind {
                            AnnotationKind::Bookmark => "BM",
                            AnnotationKind::Highlight => "HL",
                            AnnotationKind::Note => "NT",
                        };
                        let preview = a
                            .note
                            .as_deref()
                            .or(a.selected_text.as_deref())
                            .unwrap_or("");
                        format!(
                            "[{tag}] {} · {}",
                            a.locator,
                            truncate_cols(preview, w.saturating_sub(24))
                        )
                    })
                    .collect();
                self.render_list_modal(
                    &mut out,
                    w,
                    body_h,
                    "Annotations (Enter jump, d delete, e export, Esc close)",
                    &items,
                )?;
            }
            Mode::History => {
                let items: Vec<String> = self
                    .history
                    .global
                    .iter()
                    .map(|e| format!("{:>3}% · {} ({})", e.percent, e.book_title, e.updated_at))
                    .collect();
                self.render_list_modal(&mut out, w, body_h, "Reading History (Esc close)", &items)?;
            }
            Mode::Settings => {
                let items = vec![
                    format!("Engine        : {}", self.settings.engine.as_str()),
                    format!("Voice         : {}", self.settings.voice),
                    format!("Speed         : {:.1}x", self.settings.speed),
                    format!(
                        "Auto-advance  : {}",
                        if self.settings.auto_advance {
                            "on"
                        } else {
                            "off"
                        }
                    ),
                    format!("Prefetch      : {}", self.settings.prefetch_count),
                    format!("Pictures      : {}", self.settings.pictures.as_str()),
                    format!(
                        "Justify       : {}",
                        if self.settings.justify { "on" } else { "off" }
                    ),
                    format!("Margin        : {}", self.settings.margin),
                ];
                self.render_list_modal(
                    &mut out,
                    w,
                    body_h,
                    "Settings (h/l/Enter change, Esc close)",
                    &items,
                )?;
            }
            Mode::Help => {
                let lines = [
                    "j/k / arrows   Next / previous block (prefix count, e.g. 5j)",
                    "h/l            Scroll wide lines left / right",
                    "Ctrl+d/Ctrl+u  Jump down / up by jumpSize",
                    "gg / G         First / last block (<n>gg / <n>G jump to block n)",
                    "gd             Jump back in jump list",
                    "/ or ?         Find forward / backward (n/N next/prev, Esc clear)",
                    "v              Select range (y copy, H highlight, Esc cancel)",
                    "y              Copy current block (native tool or OSC 52)",
                    "p              Toggle inline pictures (blocks / text)",
                    "Enter          Open image viewer (kitty / sixel / iterm2 / half-block)",
                    "b / H          Toggle bookmark / highlight block",
                    "A / t / s      Annotations / Table of contents / Settings",
                    "z / g?         Zen mode / Help",
                    "Space          Play / stop TTS sidecar",
                    ":              Command palette (:page, :note, :export, :loadall, :graphics, :history, :quit)",
                    "q / Ctrl+c     Quit",
                ];
                self.render_text_modal(
                    &mut out,
                    w,
                    body_h,
                    "Help (j/k scroll, Esc close)",
                    &lines,
                )?;
            }
            _ => {}
        }

        // Notice / prompt line.
        if notice_rows > 0 {
            let y = (h - footer_rows - 1) as u16;
            queue!(out, MoveTo(0, y), ResetColor, Clear(ClearType::CurrentLine))
                .map_err(|e| e.to_string())?;
            let line = match self.mode {
                Mode::Search { backward } => {
                    let prefix = if backward { "?" } else { "/" };
                    let count = if !self.search_query.is_empty() {
                        format!(" ({} matches)", self.search_matches.len())
                    } else {
                        String::new()
                    };
                    format!("{prefix}{}{count}", self.input_buf)
                }
                Mode::Command => format!(":{}", self.input_buf),
                Mode::NotePrompt => format!("note: {}", self.input_buf),
                Mode::PagePrompt => format!("page: {}", self.input_buf),
                _ => {
                    if let Some(ref e) = self.error {
                        format!("! {e}")
                    } else {
                        self.notice.clone().unwrap_or_default()
                    }
                }
            };
            if self.error.is_some() && self.mode == Mode::Normal {
                queue!(out, SetAttribute(Attribute::Bold)).map_err(|e| e.to_string())?;
            }
            queue!(
                out,
                Print(truncate_cols(&line, w)),
                SetAttribute(Attribute::Reset)
            )
            .map_err(|e| e.to_string())?;
        }

        // Status bar (reverse video using terminal's default fg/bg, just like less/bat).
        if footer_rows > 0 {
            let y = (h - 1) as u16;
            let state = if self.playing {
                "PLAYING"
            } else if self.mode == Mode::Select {
                "SELECT"
            } else {
                "READY"
            };
            let loc = if let Some(p) = self.doc.blocks.get(self.cursor).and_then(|b| b.page) {
                if let Some(total) = self.doc.page_count {
                    format!("p.{p}/{total}")
                } else {
                    format!("p.{p}")
                }
            } else {
                format!("{}/{}", self.cursor + 1, self.texts.len().max(1))
            };
            let left = format!(" {} · {} ", self.doc.title, state);
            let right = format!(
                " {} · {}% · {} ",
                loc,
                self.current_percent(),
                self.graphics.backend.as_str()
            );
            let avail_left = w.saturating_sub(str_width(&right));
            let left_clip = truncate_cols(&left, avail_left);
            let gap = w.saturating_sub(str_width(&left_clip) + str_width(&right));
            queue!(
                out,
                MoveTo(0, y),
                SetAttribute(Attribute::Reverse),
                Print(&left_clip),
                Print(" ".repeat(gap)),
                Print(&right),
                SetAttribute(Attribute::Reset),
                ResetColor
            )
            .map_err(|e| e.to_string())?;
        }

        out.flush().map_err(|e| e.to_string())
    }

    fn render_list_modal(
        &self,
        out: &mut std::io::Stdout,
        w: usize,
        body_h: usize,
        title: &str,
        items: &[String],
    ) -> Result<(), String> {
        let modal_h = body_h.min(items.len().max(1) + 2);
        let scroll = self.list_cursor.saturating_sub(modal_h.saturating_sub(3));
        for r in 0..modal_h {
            queue!(
                out,
                MoveTo(0, r as u16),
                ResetColor,
                Clear(ClearType::CurrentLine)
            )
            .map_err(|e| e.to_string())?;
            if r == 0 {
                queue!(
                    out,
                    SetAttribute(Attribute::Reverse),
                    Print(format!("{:<w$}", truncate_cols(&format!(" {title}"), w))),
                    SetAttribute(Attribute::Reset)
                )
                .map_err(|e| e.to_string())?;
            } else if r == modal_h - 1 {
                queue!(
                    out,
                    SetAttribute(Attribute::Dim),
                    Print("─".repeat(w)),
                    SetAttribute(Attribute::Reset)
                )
                .map_err(|e| e.to_string())?;
            } else if items.is_empty() {
                if r == 1 {
                    queue!(
                        out,
                        SetAttribute(Attribute::Dim),
                        Print(" (empty)"),
                        SetAttribute(Attribute::Reset)
                    )
                    .map_err(|e| e.to_string())?;
                }
            } else if let Some(item) = items.get(scroll + r - 1) {
                let idx = scroll + r - 1;
                let line = truncate_cols(&format!(" {item}"), w);
                if idx == self.list_cursor {
                    queue!(
                        out,
                        SetAttribute(Attribute::Reverse),
                        Print(format!("{line:<w$}")),
                        SetAttribute(Attribute::Reset)
                    )
                    .map_err(|e| e.to_string())?;
                } else {
                    queue!(out, Print(line)).map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    }

    fn render_text_modal(
        &self,
        out: &mut std::io::Stdout,
        w: usize,
        body_h: usize,
        title: &str,
        lines: &[&str],
    ) -> Result<(), String> {
        queue!(
            out,
            MoveTo(0, 0),
            SetAttribute(Attribute::Reverse),
            Print(format!("{:<w$}", truncate_cols(&format!(" {title}"), w))),
            SetAttribute(Attribute::Reset)
        )
        .map_err(|e| e.to_string())?;
        for r in 1..body_h {
            queue!(
                out,
                MoveTo(0, r as u16),
                ResetColor,
                Clear(ClearType::CurrentLine)
            )
            .map_err(|e| e.to_string())?;
            if let Some(line) = lines.get(self.help_scroll + r - 1) {
                queue!(out, Print(truncate_cols(&format!(" {line}"), w)))
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn render_picture(
        &mut self,
        out: &mut std::io::Stdout,
        w: usize,
        h: usize,
    ) -> Result<(), String> {
        queue!(out, Clear(ClearType::All), MoveTo(0, 0), ResetColor).map_err(|e| e.to_string())?;
        let Some(block) = self.doc.blocks.get(self.cursor).map(|b| b.block.clone()) else {
            self.mode = Mode::Normal;
            return Ok(());
        };
        let Block::Image {
            ref alt,
            ref src,
            ref reason,
            ..
        } = block
        else {
            self.mode = Mode::Normal;
            return Ok(());
        };
        let name = if !alt.is_empty() {
            alt.as_str()
        } else {
            src.as_str()
        };
        let rgba = self.images.get(&block);
        let title = if let Some(ref img) = rgba {
            format!(
                " {name} · {}×{} · {} ",
                img.width,
                img.height,
                self.graphics.backend.as_str()
            )
        } else {
            format!(" {name} ")
        };
        queue!(
            out,
            SetAttribute(Attribute::Reverse),
            Print(format!("{:<w$}", truncate_cols(&title, w))),
            SetAttribute(Attribute::Reset)
        )
        .map_err(|e| e.to_string())?;

        if let Some(img) = rgba {
            let max_cols = w.saturating_sub(2).max(1);
            let max_rows = h.saturating_sub(3).max(1);
            let (cols, rows) = fit_cell_box(img.width, img.height, max_cols, max_rows);
            let col_off = ((w.saturating_sub(cols)) / 2) as u16;
            match self.graphics.backend {
                GraphicsBackend::Kitty => {
                    queue!(out, MoveTo(col_off, 1)).map_err(|e| e.to_string())?;
                    out.flush().map_err(|e| e.to_string())?;
                    let seq = wrap_for_multiplexer(
                        &encode_kitty(&img, cols, rows, 1),
                        self.graphics.multiplexer,
                    );
                    out.write_all(seq.as_bytes()).map_err(|e| e.to_string())?;
                    self.picture_sent_native = true;
                }
                GraphicsBackend::Iterm2 => {
                    if let Ok(raw) = encode_iterm2(&img, cols, rows) {
                        queue!(out, MoveTo(col_off, 1)).map_err(|e| e.to_string())?;
                        out.flush().map_err(|e| e.to_string())?;
                        let seq = wrap_for_multiplexer(&raw, self.graphics.multiplexer);
                        out.write_all(seq.as_bytes()).map_err(|e| e.to_string())?;
                        self.picture_sent_native = true;
                    }
                }
                GraphicsBackend::Sixel => {
                    queue!(out, MoveTo(col_off, 1)).map_err(|e| e.to_string())?;
                    out.flush().map_err(|e| e.to_string())?;
                    let seq =
                        wrap_for_multiplexer(&encode_sixel(&img, 64), self.graphics.multiplexer);
                    out.write_all(seq.as_bytes()).map_err(|e| e.to_string())?;
                    self.picture_sent_native = true;
                }
                _ => {
                    let grid = half_block_grid(&img, cols, rows);
                    for (ri, line) in grid.into_iter().enumerate() {
                        queue!(out, MoveTo(col_off, (ri + 1) as u16)).map_err(|e| e.to_string())?;
                        for cell in line {
                            if let Some((r, g, b)) = cell.fg {
                                queue!(out, SetForegroundColor(Color::Rgb { r, g, b }))
                                    .map_err(|e| e.to_string())?;
                            }
                            if let Some((r, g, b)) = cell.bg {
                                queue!(out, SetBackgroundColor(Color::Rgb { r, g, b }))
                                    .map_err(|e| e.to_string())?;
                            }
                            queue!(out, Print(cell.ch), ResetColor).map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
        } else {
            let msg = reason.as_deref().unwrap_or("unable to decode image");
            queue!(
                out,
                MoveTo(1, 2),
                SetAttribute(Attribute::Dim),
                Print(format!("▣ {name} · {msg}")),
                SetAttribute(Attribute::Reset)
            )
            .map_err(|e| e.to_string())?;
        }

        queue!(
            out,
            MoveTo(0, (h - 1) as u16),
            SetAttribute(Attribute::Dim),
            Print(" Esc/q/click to close"),
            SetAttribute(Attribute::Reset)
        )
        .map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())
    }
}
