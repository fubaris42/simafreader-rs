#!/usr/bin/env python3
"""simafreader TTS setup.

One-command installer for the simafreader binary and its optional TTS sidecar.
Runs under uv:

    uv run https://raw.githubusercontent.com/fubaris42/simafreader-rs/refs/heads/main/setup_tts.py

Or pinned to a release tag for reproducibility:

    uv run https://raw.githubusercontent.com/fubaris42/simafreader-rs/refs/tags/v0.1.0/setup_tts.py
"""

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import urllib.request
from pathlib import Path

SIMAF_ROOT = Path.home() / ".local" / "simafreader"
BIN_DIR = Path.home() / ".local" / "bin"
TTS_DIR = SIMAF_ROOT / "tts"
VENV_DIR = TTS_DIR / "venv"
MODEL_DIR = TTS_DIR / "Kokoro-82M-v1.0-ONNX"
CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config")) / "simafreader"
CONFIG_FILE = CONFIG_DIR / "config.json"
INSTALL_MANIFEST = SIMAF_ROOT / "install.json"

HF_COMMIT = "1939ad2a8e416c0acfeecc08a694d14ef25f2231"
HF_BASE = f"https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/{HF_COMMIT}"
GITHUB_REPO = "fubaris42/simafreader-rs"
KOKORO_ASSET = "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/voices-v1.0.bin"
KOKORO_MODEL_URL = f"{HF_BASE}/onnx/model.onnx"
KOKORO_MODEL_QUANTIZED_URL = f"{HF_BASE}/onnx/model_quantized.onnx"


def _arch_triple() -> str:
    system = platform.system().lower()
    machine = platform.machine().lower()
    if system == "linux":
        if machine in ("x86_64", "amd64"):
            return "x86_64-unknown-linux-gnu"
        if machine in ("aarch64", "arm64"):
            return "aarch64-unknown-linux-gnu"
    elif system == "darwin":
        if machine in ("x86_64", "amd64"):
            return "x86_64-apple-darwin"
        if machine in ("aarch64", "arm64"):
            return "aarch64-apple-darwin"
    raise SystemExit(f"Unsupported platform: {system}/{machine}")


def _progress_download(url: str, dest: Path) -> None:
    """Download url to dest with a simple progress indicator on stderr."""
    tmp = dest.with_suffix(dest.suffix + ".part")
    dest.parent.mkdir(parents=True, exist_ok=True)
    try:
        req = urllib.request.urlopen(url)
        total = int(req.headers.get("Content-Length", 0) or 0)
        downloaded = 0
        chunk = 64 * 1024
        with open(tmp, "wb") as f:
            while True:
                data = req.read(chunk)
                if not data:
                    break
                f.write(data)
                downloaded += len(data)
                if total > 0:
                    pct = downloaded * 100 // total
                    mb = downloaded / (1024 * 1024)
                    sys.stderr.write(f"\r  {mb:.1f} MB / {total / (1024 * 1024):.1f} MB ({pct}%)")
                    sys.stderr.flush()
                else:
                    mb = downloaded / (1024 * 1024)
                    sys.stderr.write(f"\r  {mb:.1f} MB downloaded")
                    sys.stderr.flush()
        sys.stderr.write("\n")
        sys.stderr.flush()
        os.replace(tmp, dest)
    except Exception:
        try:
            tmp.unlink()
        except OSError:
            pass
        raise


def _run(cmd: list[str], **kwargs) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, check=True, **kwargs)


def _which(name: str) -> str | None:
    return shutil.which(name)


def check_ffmpeg() -> None:
    if _which("ffplay") or _which("ffmpeg"):
        return
    system = platform.system().lower()
    if system == "linux":
        hint = "sudo apt install ffmpeg   # or: sudo dnf install ffmpeg / sudo pacman -S ffmpeg"
    elif system == "darwin":
        hint = "brew install ffmpeg"
    else:
        hint = "install ffmpeg (https://ffmpeg.org/download.html)"
    print(f"ERROR: ffmpeg/ffplay not found.\n  {hint}", file=sys.stderr)
    raise SystemExit(1)


def setup_venv(force: bool = False) -> None:
    python = VENV_DIR / "bin" / "python"
    if python.is_file() and not force:
        print(f"Venv already present: {VENV_DIR}")
        return
    print(f"Creating venv at {VENV_DIR} ...")
    VENV_DIR.parent.mkdir(parents=True, exist_ok=True)
    if VENV_DIR.exists():
        shutil.rmtree(VENV_DIR)
    _run(["uv", "venv", "--python", "3.13", str(VENV_DIR)])
    _run([
        "uv", "pip", "install",
        "--python", str(python),
        "kokoro-onnx", "edge-tts", "numpy",
    ])
    print("Venv ready.")


def download_model(quantized: bool = False, force: bool = False) -> None:
    MODEL_DIR.mkdir(parents=True, exist_ok=True)
    model_name = "model_quantized.onnx" if quantized else "model.onnx"
    model_url = KOKORO_MODEL_QUANTIZED_URL if quantized else KOKORO_MODEL_URL
    model_path = MODEL_DIR / model_name
    voices_path = MODEL_DIR / "voices-v1.0.bin"

    if model_path.is_file() and not force:
        print(f"Model already present: {model_path}")
    else:
        print(f"Downloading Kokoro model ({model_name}) from Hugging Face ...")
        _progress_download(model_url, model_path)

    if voices_path.is_file() and not force:
        print(f"Voices already present: {voices_path}")
    else:
        print("Downloading Kokoro voices (~28 MB) ...")
        _progress_download(KOKORO_ASSET, voices_path)

    print(f"Models ready in {MODEL_DIR}")


def install_binary(force: bool = False) -> None:
    triple = _arch_triple()
    asset = f"simafreader-{triple}.tar.gz"
    url = f"https://github.com/{GITHUB_REPO}/releases/latest/download/{asset}"
    sha_url = f"{url}.sha256"

    BIN_DIR.mkdir(parents=True, exist_ok=True)
    SIMAF_ROOT.mkdir(parents=True, exist_ok=True)
    target = SIMAF_ROOT / "bin" / "simafreader"
    target.parent.mkdir(parents=True, exist_ok=True)

    if target.is_file() and not force:
        print(f"Binary already installed: {target}")
    else:
        print(f"Downloading simafreader binary ({asset}) ...")
        archive = Path.home() / ".cache" / "simafreader" / asset
        archive.parent.mkdir(parents=True, exist_ok=True)
        _progress_download(url, archive)

        # Verify checksum if available
        try:
            sha_data = urllib.request.urlopen(sha_url).read().decode().strip()
            expected = sha_data.split()[0]
            h = hashlib.sha256()
            with open(archive, "rb") as f:
                for chunk in iter(lambda: f.read(64 * 1024), b""):
                    h.update(chunk)
            if h.hexdigest() != expected:
                raise SystemExit("Checksum mismatch — download may be corrupt")
            print("  checksum verified")
        except urllib.error.HTTPError:
            print("  (no checksum file found, skipping verification)")

        # Extract
        import tarfile
        with tarfile.open(archive, "r:gz") as tf:
            member = tf.getmember("simafreader")
            tf.extract(member, path=target.parent)
        target.chmod(0o755)
        print(f"Binary installed: {target}")

    # Symlink into ~/.local/bin
    link = BIN_DIR / "simafreader"
    if link.is_symlink():
        try:
            if link.resolve() == target.resolve():
                pass  # already correct
            else:
                if force:
                    link.unlink()
                else:
                    print(f"Warning: {link} points elsewhere; use --force to replace")
                    return
        except OSError:
            if force:
                link.unlink()
    elif link.exists():
        if force:
            link.unlink()
        else:
            print(f"Warning: {link} exists and is not our symlink; use --force to replace")
            return
    if not link.exists() and not link.is_symlink():
        link.symlink_to(target.relative_to(BIN_DIR) if False else target)
    print(f"Symlink: {link} -> {target}")

    # PATH check
    path_dirs = os.environ.get("PATH", "").split(os.pathsep)
    if str(BIN_DIR) not in path_dirs:
        shell = os.environ.get("SHELL", "")
        if "fish" in shell:
            hint = f'  fish_add_path {BIN_DIR}'
        else:
            hint = f'  export PATH="$HOME/.local/bin:$PATH"'
            rc = "~/.bashrc or ~/.zshrc"
        print(f"\nWARNING: {BIN_DIR} is not in your PATH.")
        print(f"  Add to {rc}: {hint}")
        print("  Then open a new terminal.")


def write_config() -> None:
    CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    existing = {}
    if CONFIG_FILE.is_file():
        try:
            existing = json.loads(CONFIG_FILE.read_text())
        except json.JSONDecodeError:
            existing = {}
    model_path = MODEL_DIR / "kokoro-v1.0.onnx"
    voices_path = MODEL_DIR / "voices-v1.0.bin"
    existing["kokoroModelPath"] = str(model_path)
    existing["kokoroVoicesPath"] = str(voices_path)
    existing["kokoroModelDir"] = str(MODEL_DIR)
    CONFIG_FILE.write_text(json.dumps(existing, indent=2) + "\n")
    print(f"Config updated: {CONFIG_FILE}")


def write_manifest(quantized: bool) -> None:
    SIMAF_ROOT.mkdir(parents=True, exist_ok=True)
    manifest = {
        "binary": str(SIMAF_ROOT / "bin" / "simafreader"),
        "python": str(VENV_DIR / "bin" / "python"),
        "model_dir": str(MODEL_DIR),
        "model": "model_quantized.onnx" if quantized else "model.onnx",
        "voices": "voices-v1.0.bin",
    }
    INSTALL_MANIFEST.write_text(json.dumps(manifest, indent=2) + "\n")


def main() -> None:
    parser = argparse.ArgumentParser(description="simafreader TTS setup")
    parser.add_argument("--no-tts", action="store_true", help="install only the simafreader binary")
    parser.add_argument("--tts-only", action="store_true", help="install only the TTS runtime")
    parser.add_argument("--force", action="store_true", help="re-download/reinstall everything")
    parser.add_argument("--quantized", action="store_true", help="use the quantized model (~110 MB instead of ~300 MB)")
    parser.add_argument("--no-binary", action="store_true", help="skip binary installation")
    args = parser.parse_args()

    install_binary_flag = not args.no_tts and not args.no_binary
    install_tts = not args.no_tts

    if install_tts:
        check_ffmpeg()

    if install_binary_flag:
        install_binary(force=args.force)

    if install_tts:
        setup_venv(force=args.force)
        download_model(quantized=args.quantized, force=args.force)
        write_config()
        write_manifest(args.quantized)

    print("\nDone.")
    if install_tts:
        print("  TTS is ready. Launch simafreader and press Space to read aloud.")
    else:
        print("  Binary installed. Run setup_tts.py without --no-tts for TTS.")


if __name__ == "__main__":
    main()