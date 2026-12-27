# simafreader

Minimal terminal document reader with inline images, caching, annotations, and
optional text-to-speech. Supports EPUB, HTML/XHTML, PDF, and DJVU.

## Features

- Reads EPUB, HTML, XHTML, PDF, and DJVU documents in the terminal
- Inline image rendering via kitty, sixel, iTerm2, or half-block fallbacks
- Page-windowed loading for large PDFs and DJVUs
- Disk cache for extracted text (gzip-compressed, LRU-evicted)
- Bookmarks, highlights, and notes persisted per document
- Search, table of contents, and command palette
- Zen mode for distraction-free reading
- Optional TTS sidecar (local kokoro voices or cloud edge-tts)

## Requirements

- Rust (edition 2021) and Cargo
- External tools (optional, for PDF/DJVU):
  - `pdftotext`, `pdfinfo` (from poppler-utils)
  - `djvutxt`, `djvudump` (from djvulibre)
- Clipboard: `xclip`, `xsel`, `wl-copy`/`wl-paste`, or `pbcopy`/`pbpaste`
  (falls back to OSC 52 on a TTY)
- For TTS: Python 3.13+ with the venv managed by [uv](https://github.com/astral-sh/uv)

## Build

```sh
cargo build --release
```

The binary is `target/release/simafreader`.

## TTS (optional)

```sh
uv sync
```

This creates a `.venv` with kokoro-onnx, edge-tts, numpy, and sounddevice. The
binary auto-detects `.venv/bin/python`.

Two engines are available (toggle in the settings UI):

- **kokoro** — runs entirely on-device (default).
- **edge-tts** — cloud service; document text is sent to Microsoft's servers
  for speech synthesis. Use with care for sensitive documents.

Override the interpreter with `SIMAFREADER_PYTHON=/path/to/python`.

## Usage

```sh
simafreader [OPTIONS] <file>
```

Options:

- `-h, --help` — print help
- `-V, --version` — print version
- `--init` — create a default config file and exit
- `--zen` — start in zen mode
- `--justify` — justify paragraphs
- `--graphics <MODE>` — auto, kitty, sixel, iterm2, unicode, none
- `--margin <N>` — side margin in characters (0-8)

Keybindings (press `g?` in-app for the full list):

- `j`/`k`, arrows — next/previous block
- `Ctrl+d`/`Ctrl+u` — jump down/up by jump size
- `gg`/`G` — first/last block
- `/` or `?` — search forward/backward
- `v` — select range (y copy, H highlight)
- `y` — copy current block
- `p` — toggle inline pictures
- `Enter` — open image viewer
- `b`/`H` — toggle bookmark/highlight
- `A`/`t`/`s` — annotations / table of contents / settings
- `Space` — play/stop TTS
- `q` / `Ctrl+c` — quit

Commands (`:`): `page`, `note`, `export`, `loadall`, `graphics`, `history`, `quit`.

## Configuration

Config file: `~/.config/simafreader/config.json` (XDG_CONFIG_HOME respected).
Create a default config with `simafreader --init`.

Environment variables:

- `SIMAFREADER_CONFIG_DIR`, `SIMAFREADER_DATA_DIR`, `SIMAFREADER_CACHE_DIR`
- `SIMAFREADER_PYTHON` — Python interpreter for the TTS sidecar
- `SIMAFREADER_GRAPHICS`, `SIMAFREADER_PDFTOTEXT`, `SIMAFREADER_PLAYER`
- `SIMAFREADER_KOKORO_DIR`, `SIMAFREADER_KOKORO_MODEL`, `SIMAFREADER_KOKORO_VOICES`
- `SIMAFREADER_PDF_TIMEOUT_MS`, `SIMAFREADER_PREFETCH_COUNT`
- `SIMAFREADER_WORKER_POLL_SEC`, `SIMAFREADER_PLAYER_KILL_TIMEOUT_SEC`
- `SIMAFREADER_EDGE_TIMEOUT_SEC`
- `XDG_CACHE_HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `HOME`

## Cache

Cache root: `~/.cache/simafreader` (XDG_CACHE_HOME respected). Entries are
gzip-compressed and LRU-evicted when the cache exceeds `cacheMaxBytes`
(default 1 GB). Keys are derived from the file content, so a file replaced
in place (even with a preserved mtime) never serves stale data.

## License

MIT — see [LICENSE](LICENSE).