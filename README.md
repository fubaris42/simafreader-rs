# simafreader

Minimal terminal document reader with inline images, caching, annotations, and
optional text-to-speech. Supports EPUB, HTML/XHTML, PDF, and DJVU.

## Features

- Reads EPUB, HTML, XHTML, PDF, and DJVU documents in the terminal
- Inline image rendering via kitty, sixel, iTerm2, or half-block fallbacks
- Image viewer for full-screen image display
- PDF and DJVU page image rendering (each page rendered as an inline image)
- Page-windowed loading for large PDFs and DJVUs (configurable threshold)
- Disk cache for extracted text (gzip-compressed, LRU-evicted, content-hash keyed)
- Bookmarks, highlights, and notes persisted per document
- Full-text search with next/prev match navigation
- Table of contents navigation
- Zen mode for distraction-free reading
- Command palette for page jumps, notes, exports, and settings
- Mouse support (click to jump, scroll)
- OSC 52 clipboard fallback for remote/SSH sessions
- Optional TTS sidecar (local kokoro voices or cloud edge-tts)

## Requirements

- Rust (edition 2021) and Cargo
- External tools (optional, for PDF/DJVU):
  - `pdftotext`, `pdfinfo` (from poppler-utils)
  - `djvutxt`, `djvudump` (from djvulibre)
  - `pdftoppm` (from poppler-utils) — for PDF page image rendering
  - `ddjvu` (from djvulibre) — for DJVU page image rendering
  - `convert` (from ImageMagick) — for DJVU image conversion
- Clipboard (optional): `xclip`, `xsel`, `wl-copy`/`wl-paste`, or `pbcopy`/`pbpaste` (macOS only)
- For TTS: Python 3.13+ with [uv](https://github.com/astral-sh/uv), plus `ffmpeg` (for `ffplay`)

## Build

```sh
cargo build --release
```

The binary is `target/release/simafreader`.

## TTS (optional)

Install the TTS sidecar with the one-command installer:

```sh
uv run https://raw.githubusercontent.com/fubaris42/simafreader-rs/refs/heads/main/setup_tts.py
```

This creates a venv at `~/.local/simafreader/tts/venv/` with kokoro-onnx, edge-tts,
and numpy, downloads the Kokoro model (~300 MB from Hugging Face), installs the
simafreader binary to `~/.local/bin/`, and updates `~/.config/simafreader/config.json`.

Flags: `--no-tts` (binary only), `--tts-only`, `--force`, `--quantized`
(~110 MB model instead of ~300 MB), `--no-binary`.

Two engines are available (toggle in the settings UI):

- **kokoro** — runs entirely on-device (default).
- **edge-tts** — cloud service; document text is sent to Microsoft's servers
  for speech synthesis. Use with care for sensitive documents.

Override the interpreter with `SIMAFREADER_PYTHON=/path/to/python`. Override the
model paths with `SIMAFREADER_KOKORO_MODEL` / `SIMAFREADER_KOKORO_VOICES` /
`SIMAFREADER_KOKORO_DIR`.

### TTS dependencies

- `ffmpeg` (provides `ffplay`) — required for audio playback
- Python 3.13+ with: `kokoro-onnx`, `edge-tts`, `numpy`
- `espeak-ng` data is bundled inside the kokoro-onnx wheel (no system install needed)

## Usage

```sh
simafreader [OPTIONS] <file>
```

Options:

- `-h, --help` — print help and exit
- `-V, --version` — print version and exit
- `--init` — create a default config file and exit
- `--zen` — start in zen mode
- `--justify` — justify paragraphs
- `--graphics <MODE>` — auto, kitty, sixel, iterm2, unicode, none
- `--margin <N>` — side margin in characters (0-8)

## Keybindings

Press `g?` or `z` in-app for the full help overlay.

| Key | Action |
|---|---|
| `j` / `k` / arrows | Next / previous block (prefix count, e.g. `5j`) |
| `h` / `l` | Scroll wide lines left / right |
| `Ctrl+d` / `Ctrl+u` | Jump down / up by jump size |
| `gg` / `G` | First / last block (`<n>gg` / `<n>G` jump to block n) |
| `gd` | Jump back in jump list |
| `/` or `?` | Find forward / backward (`n`/`N` next/prev, `Esc` clear) |
| `v` | Select range (`y` copy, `H` highlight, `Esc` cancel) |
| `y` | Copy current block (native tool or OSC 52) |
| `p` | Toggle inline pictures (blocks / text) |
| `Enter` | Open image viewer (kitty / sixel / iterm2 / half-block) |
| `b` / `H` | Toggle bookmark / highlight block |
| `A` / `t` / `s` | Annotations / table of contents / settings |
| `z` / `g?` | Zen mode / help |
| `Space` | Play / stop TTS sidecar |
| `:` | Command palette |
| `q` / `Ctrl+c` | Quit |

## Commands (command palette with `:`)

- `:page` — jump to a page number
- `:note` — add a note to the current block
- `:export` — export annotations to markdown
- `:loadall` — load the full document (for partially-loaded PDFs/DJVUs)
- `:graphics` — change graphics backend
- `:history` — show reading history
- `:quit` — quit

## Settings UI (`s` key)

| Row | Setting | Values |
|---|---|---|
| 0 | Engine | kokoro / edge-tts |
| 1 | Voice | engine-specific voice list |
| 2 | Speed | adjustable (default 1.0) |
| 3 | Auto-advance | on / off |
| 4 | Prefetch count | 0-5 |
| 5 | Pictures | blocks / text |
| 6 | Justify | on / off |
| 7 | Margin | 0-8 |

## Configuration

Config file: `~/.config/simafreader/config.json` (respects `XDG_CONFIG_HOME` and
`SIMAFREADER_CONFIG_DIR`). Create a default config with `simafreader --init`.

Config fields (all optional, defaults shown):

| Field | Default | Description |
|---|---|---|
| `engine` | `kokoro` | TTS engine: `kokoro` or `edge-tts` |
| `voice` | `af_heart` | Voice name |
| `speed` | `1.0` | Playback speed |
| `autoAdvance` | `true` | Auto-advance to next block after TTS |
| `prefetchCount` | `2` | Paragraphs to prefetch for TTS |
| `speedMin` / `speedMax` / `speedStep` | `0.7` / `1.8` / `0.1` | Speed range and step |
| `jumpSize` | `10` | Blocks to jump with Ctrl+d/u |
| `customVoices` | `{kokoro:[], edge-tts:[]}` | Custom voice names |
| `edgePlayer` | `auto` | Audio player for edge-tts (auto → ffplay or mpv) |
| `edgePlayerArgs` | `null` | Custom player args (overrides defaults) |
| `kokoroModelDir` | `null` | Kokoro model directory |
| `kokoroModelPath` | `null` | Path to kokoro model file |
| `kokoroVoicesPath` | `null` | Path to kokoro voices file |
| `workerPollIntervalSec` | `0.02` | TTS worker poll interval |
| `playerKillTimeoutSec` | `2.0` | Player kill timeout |
| `pdf.timeoutMs` | `30000` | pdftotext timeout |
| `pdf.preserveLayout` | `true` | Preserve PDF layout |
| `pdf.pdftotextBin` | `pdftotext` | pdftotext binary name/path |
| `pdf.renderPageImages` | `true` | Render each PDF/DJVU page to a PNG image |
| `pdf.imageDpi` | `100` | DPI for rendered page images |
| `graphics` | `auto` | Graphics backend |
| `margin` | `0` | Side margin (0-8) |
| `justify` | `false` | Justify paragraphs |
| `clickToJump` | `true` | Click to jump to block |
| `pictures` | `blocks` | Picture mode: `blocks` or `text` |
| `pdfPartialLoadThresholdMb` | `50` | PDFs/DJVUs >= this size (MB) use page-windowed loading. 0 = always, -1 = never |
| `pdfWindowPages` | `50` | Pages per window when partial-loading |
| `cache` | `true` | Enable disk cache |
| `cacheDir` | `null` | Cache directory (null = XDG default) |
| `cacheMaxBytes` | `1073741824` | Max cache size in bytes (0 disables writes) |
| `cacheCompress` | `true` | Gzip-compress cached entries |

## Environment Variables

| Variable | Description |
|---|---|
| `SIMAFREADER_CONFIG_DIR` | Config directory override |
| `SIMAFREADER_DATA_DIR` | Data directory override (annotations, history) |
| `SIMAFREADER_CACHE_DIR` | Cache directory override |
| `SIMAFREADER_PYTHON` | Python interpreter for TTS sidecar |
| `SIMAFREADER_GRAPHICS` | Graphics backend override |
| `SIMAFREADER_KOKORO_DIR` | Kokoro model directory |
| `SIMAFREADER_KOKORO_MODEL` | Kokoro model file path |
| `SIMAFREADER_KOKORO_VOICES` | Kokoro voices file path |
| `SIMAFREADER_PLAYER` | Audio player override |
| `SIMAFREADER_PDFTOTEXT` | pdftotext binary override |
| `SIMAFREADER_PDF_TIMEOUT_MS` | pdftotext timeout override |
| `SIMAFREADER_PREFETCH_COUNT` | TTS prefetch count (0-5) |
| `SIMAFREADER_WORKER_POLL_SEC` | TTS worker poll interval |
| `SIMAFREADER_PLAYER_KILL_TIMEOUT_SEC` | Player kill timeout |
| `SIMAFREADER_EDGE_TIMEOUT_SEC` | Edge TTS timeout (worker) |
| `SIMAFREADER_TTS_WORKER` | Path to on-disk TTS worker script (overrides embedded) |
| `XDG_CACHE_HOME` | XDG cache directory |
| `XDG_CONFIG_HOME` | XDG config directory |
| `XDG_DATA_HOME` | XDG data directory |
| `HOME` | Home directory |

## Directories

| Purpose | Default location |
|---|---|
| Config | `~/.config/simafreader/` |
| Cache | `~/.cache/simafreader/` |
| Data (annotations, history) | `~/.local/share/simafreader/` |
| TTS venv | `~/.local/simafreader/tts/venv/` |
| TTS model | `~/.local/simafreader/tts/Kokoro-82M-v1.0-ONNX/` |

All respect XDG environment variables and `SIMAFREADER_*_DIR` overrides.

## Cache

- **Location**: `~/.cache/simafreader/` (XDG_CACHE_HOME respected)
- **Keys**: derived from file content + canonicalized path (no stale data from `cp -p`)
- **Format**: JSON or gzip-compressed JSON
- **Eviction**: LRU by mtime when cache exceeds `cacheMaxBytes`
- **Schema version**: `rs-2` (older caches are invalidated automatically)

## Annotations & History

- Stored in `~/.local/share/simafreader/` (XDG_DATA_HOME respected)
- Bookmarks, highlights, and notes are persisted per document
- Reading history tracks visited documents and cursor positions
- Corrupt files are quarantined (renamed with `.corrupt-<timestamp>` suffix)

## Graphics Backends

| Mode | Description |
|---|---|
| `auto` | Auto-detect terminal capabilities |
| `kitty` | Kitty graphics protocol |
| `sixel` | Sixel graphics |
| `iterm2` | iTerm2 inline images |
| `unicode` | Half-block Unicode rendering |
| `none` | Disable images |

## Image Viewer

Full-screen image viewer supporting: kitty, sixel, iterm2, half-block (auto-selected).

## Partial Loading

PDFs and DJVUs above the size threshold (default 50 MB) load in page windows
(default 50 pages per window). Use `:loadall` to load the full document.

## Limitations

- PDF and DJVU support requires external tools (`pdftotext`, `djvutxt`, `djvudump`)
- TTS requires Python 3.13+ and `ffmpeg` (for `ffplay`)
- `edge-tts` engine sends document text to Microsoft's cloud servers
- Unix-only (uses `std::os::unix`, `libc::kill`, `libc::getuid`)
- Cache keys include the canonicalized path; moving a file causes a cache miss
  (re-parse) rather than a stale hit
- No Windows support
- Large documents may use significant memory during parsing
- `tui.rs` (~1800 lines) has limited test coverage

## Privacy

- **kokoro** engine: fully local, no network access
- **edge-tts** engine: sends document text to Microsoft's cloud TTS service
- Cache and annotations are stored locally on disk
- No telemetry or analytics

## License

MIT — see [LICENSE](LICENSE).