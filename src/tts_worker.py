#!/usr/bin/env python3
"""Line-delimited JSON TTS worker. Optional engines fail as JSON events, never crashes the UI."""

import asyncio
from collections import deque
import json
import math
import os
import re
import shutil
import signal
import subprocess
import sys
import threading

current = None
lock = threading.RLock()
emit_lock = threading.Lock()
synth_lock = threading.Lock()
kokoro_lock = threading.Lock()
playback_lock = threading.Lock()
prefetch_lock = threading.Lock()
inflight_lock = threading.Lock()
inflight_kokoro = {}
prefetch_gen = 0
prefetch_queue_lock = threading.Lock()
prefetch_event = threading.Event()
prefetch_pending = None
prefetch_worker_started = False
shutting_down = False

kokoro = None
kokoro_loaded_paths = None
prefetched = {}

MAX_PREFETCH = 2
MAX_LOOKAHEAD_ITEMS = 6
MAX_LOOKAHEAD_CHARS = 1600
MAX_PREFETCH_BYTES = 16 * 1024 * 1024
MAX_PREFETCH_TEXT_CHARS = 8000
MAX_LINE_BYTES = 1024 * 1024
STREAM_SPLIT_MIN_CHARS = 160
INTER_SENTENCE_PAUSE_SEC = 0.18
_ABBREV_RE = re.compile(r"\b(?:Mr|Mrs|Ms|Dr|Prof|Sr|Jr|St|vs|etc|e\.g|i\.e|[A-Z])\.$")
ENGINES = {"kokoro", "edge-tts"}


def _env_float(name, default, lo, hi):
    try:
        value = float(os.environ[name])
        if math.isfinite(value) and lo <= value <= hi:
            return value
    except (KeyError, ValueError):
        pass
    return default


def _env_int(name, default, lo, hi):
    try:
        value = int(os.environ[name])
        if lo <= value <= hi:
            return value
    except (KeyError, ValueError):
        pass
    return default


config = {
    "prefetch_count": _env_int("SIMAFREADER_PREFETCH_COUNT", MAX_PREFETCH, 0, 5),
    "speed_min": 0.5,
    "speed_max": 3.0,
    "kokoro_model_dir": os.environ.get("SIMAFREADER_KOKORO_DIR") or None,
    "kokoro_model_path": os.environ.get("SIMAFREADER_KOKORO_MODEL") or None,
    "kokoro_voices_path": os.environ.get("SIMAFREADER_KOKORO_VOICES") or None,
    "edge_player": os.environ.get("SIMAFREADER_PLAYER") or "auto",
    "edge_player_args": None,
    "poll_interval_sec": _env_float("SIMAFREADER_WORKER_POLL_SEC", 0.02, 0.005, 0.5),
    "player_kill_timeout_sec": _env_float(
        "SIMAFREADER_PLAYER_KILL_TIMEOUT_SEC", 2.0, 0.5, 10.0
    ),
    "edge_timeout_sec": _env_float("SIMAFREADER_EDGE_TIMEOUT_SEC", 30.0, 2.0, 120.0),
}


def emit(value):
    global shutting_down
    try:
        with emit_lock:
            sys.stdout.write(json.dumps(value) + "\n")
            sys.stdout.flush()
    except (BrokenPipeError, OSError):
        shutting_down = True
        stop()


def _entry_bytes(value):
    if isinstance(value, (bytes, bytearray)):
        return len(value)
    if isinstance(value, tuple) and value:
        audio = value[0]
        nbytes = getattr(audio, "nbytes", None)
        if isinstance(nbytes, int):
            return nbytes
    return 0


def _prefetch_limit():
    return config.get("prefetch_count", MAX_PREFETCH)


def prefetch_texts(request):
    limit = _prefetch_limit()
    if limit <= 0:
        return []
    values = request.get("next_texts")
    if not isinstance(values, list):
        legacy = request.get("next_text")
        values = [legacy] if isinstance(legacy, str) else []
    result = [
        text
        for text in values
        if isinstance(text, str)
        and text.strip()
        and len(text) <= MAX_PREFETCH_TEXT_CHARS
    ][:limit]
    extra = request.get("lookahead_texts")
    if isinstance(extra, list):
        total_chars = sum(len(t) for t in result)
        seen = set(result)
        for text in extra:
            if len(result) >= MAX_LOOKAHEAD_ITEMS or total_chars >= MAX_LOOKAHEAD_CHARS:
                break
            if (
                isinstance(text, str)
                and text.strip()
                and len(text) <= MAX_PREFETCH_TEXT_CHARS
                and text not in seen
            ):
                if (
                    total_chars + len(text) > MAX_LOOKAHEAD_CHARS
                    and len(result) >= limit
                ):
                    break
                result.append(text)
                seen.add(text)
                total_chars += len(text)
    return result


def has_prefetch(key):
    with prefetch_lock:
        return key in prefetched


def take_prefetch(key):
    with prefetch_lock:
        return prefetched.pop(key, None)


def store_prefetch(job, key, value, max_entries=None):
    limit = _prefetch_limit() if max_entries is None else max_entries
    if limit <= 0 or _entry_bytes(value) > MAX_PREFETCH_BYTES:
        return
    with prefetch_lock:
        if job["stop"].is_set():
            return
        prefetched.pop(key, None)
        prefetched[key] = value
        while len(prefetched) > limit:
            prefetched.pop(next(iter(prefetched)))
        total_bytes = sum(_entry_bytes(v) for v in prefetched.values())
        while prefetched and total_bytes > MAX_PREFETCH_BYTES:
            evicted = prefetched.pop(next(iter(prefetched)))
            total_bytes -= _entry_bytes(evicted)


def _store_prefetch_by_gen(gen, key, value, max_entries):
    if max_entries <= 0 or _entry_bytes(value) > MAX_PREFETCH_BYTES:
        return
    with prefetch_lock:
        if gen != prefetch_gen:
            return
        prefetched.pop(key, None)
        prefetched[key] = value
        while len(prefetched) > max_entries:
            prefetched.pop(next(iter(prefetched)))
        total_bytes = sum(_entry_bytes(v) for v in prefetched.values())
        while prefetched and total_bytes > MAX_PREFETCH_BYTES:
            evicted = prefetched.pop(next(iter(prefetched)))
            total_bytes -= _entry_bytes(evicted)


class _KokoroOutputStream:
    """Single reusable sounddevice OutputStream for gapless paragraph auto-advance."""

    def __init__(self):
        self._lock = threading.Lock()
        self._stream = None
        self._rate = None
        self._queue = deque()
        self._head = None
        self._pos = 0

    def _callback(self, outdata, frames, _time_info, _status):
        written = 0
        with self._lock:
            while written < frames:
                if self._head is None:
                    if not self._queue:
                        break
                    item = self._queue.popleft()
                    if item[0] == "done":
                        item[1].set()
                        continue
                    self._head = item[1]
                    self._pos = 0
                remaining = len(self._head) - self._pos
                need = frames - written
                take = remaining if remaining < need else need
                outdata[written : written + take, 0] = self._head[
                    self._pos : self._pos + take
                ]
                self._pos += take
                written += take
                if self._pos >= len(self._head):
                    self._head = None
                    self._pos = 0
            # Drain any trailing done markers that immediately follow the last sample.
            while self._head is None and self._queue and self._queue[0][0] == "done":
                self._queue.popleft()[1].set()
        if written < frames:
            outdata[written:, 0] = 0.0

    def ensure_open(self, sd, rate):
        with self._lock:
            if (
                self._stream is not None
                and self._rate == rate
                and getattr(self._stream, "active", False)
            ):
                return
            old = self._stream
            self._stream = None
            self._rate = None
        if old is not None:
            try:
                old.stop()
                old.close()
            except Exception:
                pass
        stream = sd.OutputStream(
            samplerate=rate, channels=1, dtype="float32", callback=self._callback
        )
        stream.start()
        with self._lock:
            self._stream = stream
            self._rate = rate

    def enqueue(self, audio, np_mod):
        arr = np_mod.asarray(audio, dtype=np_mod.float32).reshape(-1)
        if arr.size == 0:
            return
        with self._lock:
            self._queue.append(("audio", arr))

    def mark_done(self, done_event):
        with self._lock:
            self._queue.append(("done", done_event))

    def clear(self):
        with self._lock:
            self._queue.clear()
            self._head = None
            self._pos = 0

    def close(self):
        with self._lock:
            self._queue.clear()
            self._head = None
            self._pos = 0
            old = self._stream
            self._stream = None
            self._rate = None
        if old is not None:
            try:
                old.stop()
                old.close()
            except Exception:
                pass


_kokoro_player = _KokoroOutputStream()


def _clear_pending_prefetch():
    global prefetch_pending
    with prefetch_queue_lock:
        prefetch_pending = None


def _schedule_prefetch(task):
    global prefetch_pending, prefetch_worker_started
    with prefetch_queue_lock:
        prefetch_pending = task
        if not prefetch_worker_started:
            prefetch_worker_started = True
            threading.Thread(target=_prefetch_loop, daemon=True).start()
    prefetch_event.set()


def _prefetch_loop():
    global prefetch_pending
    while not shutting_down:
        prefetch_event.wait()
        prefetch_event.clear()
        while not shutting_down:
            with prefetch_queue_lock:
                task, prefetch_pending = prefetch_pending, None
            if task is None:
                break
            try:
                task()
            except Exception:
                pass


def _close_process(process):
    try:
        if process.stdin:
            process.stdin.close()
    except (BrokenPipeError, OSError, ValueError):
        pass
    try:
        process.kill()
    except (ProcessLookupError, OSError):
        pass
    try:
        process.wait(timeout=config["player_kill_timeout_sec"])
    except Exception:
        pass


def stop(preserve_stream=False, preserve_prefetch=False):
    global current, prefetch_gen
    if not preserve_prefetch:
        with prefetch_lock:
            prefetch_gen += 1
        _clear_pending_prefetch()
    if not preserve_stream:
        _kokoro_player.clear()
    with lock:
        job, current = current, None
    if job:
        job["stop"].set()
        process = job.get("process")
        if process:
            try:
                if process.stdin:
                    process.stdin.close()
            except (BrokenPipeError, OSError, ValueError):
                pass
            try:
                process.kill()
            except (ProcessLookupError, OSError):
                pass


def _resolve_kokoro_paths():
    model_path = config.get("kokoro_model_path")
    voices_path = config.get("kokoro_voices_path")
    if model_path and voices_path:
        if os.path.isfile(model_path) and os.path.isfile(voices_path):
            return model_path, voices_path
        raise RuntimeError(
            f"Kokoro model files not found at configured paths ({model_path}, {voices_path})"
        )
    custom_dir = config.get("kokoro_model_dir")
    roots = (
        [os.path.expanduser(custom_dir)]
        if custom_dir
        else [os.path.expanduser("~/.local/share/kokoro"), "./models"]
    )
    for root in roots:
        m = (
            model_path
            if model_path and os.path.isfile(model_path)
            else os.path.join(root, "kokoro-v1.0.onnx")
        )
        v = (
            voices_path
            if voices_path and os.path.isfile(voices_path)
            else os.path.join(root, "voices-v1.0.bin")
        )
        if os.path.isfile(m) and os.path.isfile(v):
            return m, v
    raise RuntimeError(
        "Kokoro models missing; download them to ~/.local/share/kokoro/ (see README)"
    )


def load_kokoro():
    global kokoro, kokoro_loaded_paths
    paths = _resolve_kokoro_paths()
    if kokoro is not None and kokoro_loaded_paths == paths:
        return kokoro
    with kokoro_lock:
        if kokoro is not None and kokoro_loaded_paths == paths:
            return kokoro
        try:
            from kokoro_onnx import Kokoro
        except ImportError as exc:
            raise RuntimeError(
                "Kokoro TTS is not installed (pip install kokoro-onnx sounddevice)"
            ) from exc
        kokoro = Kokoro(paths[0], paths[1])
        kokoro_loaded_paths = paths
        return kokoro


def key_for(request, text):
    return (request["engine"], request["voice"], request["speed"], text)


def _schedule_kokoro_prefetch(engine, request, upcoming, gen):
    if not upcoming:
        return
    max_entries = max(_prefetch_limit(), len(upcoming))

    def prefetch():
        speed = request["speed"]
        for next_text in upcoming:
            if shutting_down or gen != prefetch_gen:
                return
            key = key_for(request, next_text)
            if has_prefetch(key):
                continue
            with inflight_lock:
                if key in inflight_kokoro:
                    continue
                entry = {
                    "event": threading.Event(),
                    "value": None,
                    "error": None,
                    "waiters": 0,
                }
                inflight_kokoro[key] = entry
            try:
                with synth_lock:
                    if shutting_down:
                        return
                    with inflight_lock:
                        has_waiter = entry["waiters"] > 0
                    if gen != prefetch_gen and not has_waiter:
                        return
                    if has_prefetch(key):
                        return
                    value = engine.create(
                        next_text, voice=request["voice"], speed=speed
                    )
                with inflight_lock:
                    entry["value"] = value
                    has_waiter = entry["waiters"] > 0
                    if inflight_kokoro.get(key) is entry:
                        del inflight_kokoro[key]
                if not has_waiter:
                    _store_prefetch_by_gen(gen, key, value, max_entries)
            except Exception as exc:
                with inflight_lock:
                    entry["error"] = exc
            finally:
                with inflight_lock:
                    if inflight_kokoro.get(key) is entry:
                        del inflight_kokoro[key]
                entry["event"].set()

    _schedule_prefetch(prefetch)


def _await_inflight_kokoro(job, key, poll):
    with inflight_lock:
        entry = inflight_kokoro.get(key)
        if entry is None:
            return None, False
        entry["waiters"] += 1
    while not entry["event"].wait(poll):
        if job["stop"].is_set() or shutting_down:
            with inflight_lock:
                entry["waiters"] = max(0, entry["waiters"] - 1)
            return None, True
    if entry["error"] is not None:
        raise entry["error"]
    if entry["value"] is not None:
        return entry["value"], True
    # Entry finished without storing (e.g. cache already populated right before wait).
    cached = take_prefetch(key)
    return cached, cached is not None


def _split_sentences(text):
    stripped = text.strip()
    if len(stripped) <= STREAM_SPLIT_MIN_CHARS:
        return [stripped] if stripped else []
    parts = [p.strip() for p in re.split(r"(?<=[.!?])\s+", stripped) if p.strip()]
    if len(parts) <= 1:
        return parts
    merged = []
    for part in parts:
        if merged and _ABBREV_RE.search(merged[-1]):
            merged[-1] = f"{merged[-1]} {part}"
        else:
            merged.append(part)
    return merged


def _stream_kokoro_chunks(engine, job, request, on_chunk):
    speed = request["speed"]
    segments = _split_sentences(request["text"])
    if not segments:
        return False
    pause_buf_cache = {}

    def emit_pause(rate):
        if rate not in pause_buf_cache:
            import numpy as np

            pause_buf_cache[rate] = np.zeros(
                int(rate * INTER_SENTENCE_PAUSE_SEC), dtype=np.float32
            )
        on_chunk(pause_buf_cache[rate], rate)

    if hasattr(engine, "create_stream"):

        async def produce():
            for idx, segment in enumerate(segments):
                if job["stop"].is_set() or shutting_down:
                    break
                last_rate = None
                async for audio, rate in engine.create_stream(
                    segment, voice=request["voice"], speed=speed
                ):
                    if job["stop"].is_set() or shutting_down:
                        break
                    last_rate = rate
                    on_chunk(audio, rate)
                if (
                    idx < len(segments) - 1
                    and last_rate is not None
                    and not job["stop"].is_set()
                    and not shutting_down
                ):
                    emit_pause(last_rate)

        with synth_lock:
            if job["stop"].is_set() or shutting_down:
                return False
            asyncio.run(produce())
        return not job["stop"].is_set()

    with synth_lock:
        for idx, segment in enumerate(segments):
            if job["stop"].is_set() or shutting_down:
                return False
            audio, rate = engine.create(segment, voice=request["voice"], speed=speed)
            if job["stop"].is_set() or shutting_down:
                return False
            on_chunk(audio, rate)
            if idx < len(segments) - 1:
                emit_pause(rate)
    return True


def play_kokoro(job, request):
    try:
        import sounddevice as sd
    except ImportError as exc:
        raise RuntimeError(
            "sounddevice is not installed (pip install sounddevice)"
        ) from exc
    engine = load_kokoro()
    key = key_for(request, request["text"])
    poll = config["poll_interval_sec"]
    gen = job.get("prefetch_gen", prefetch_gen)
    upcoming = prefetch_texts(request)
    use_output_stream = hasattr(sd, "OutputStream")
    if use_output_stream:
        import numpy as np

        done_event = threading.Event()
        opened = False

        def push_chunk(audio, rate):
            nonlocal opened
            if job["stop"].is_set() or shutting_down:
                return
            if not opened:
                with playback_lock:
                    if job["stop"].is_set() or shutting_down:
                        return
                    _kokoro_player.ensure_open(sd, rate)
                    opened = True
            _kokoro_player.enqueue(audio, np)

        audio_rate = take_prefetch(key)
        if audio_rate is None:
            audio_rate, waited = _await_inflight_kokoro(job, key, poll)
            if job["stop"].is_set():
                return False
            if waited and audio_rate is None:
                audio_rate = take_prefetch(key)

        if audio_rate is not None:
            audio, rate = audio_rate
            if job["stop"].is_set():
                return False
            push_chunk(audio, rate)
            _kokoro_player.mark_done(done_event)
            _schedule_kokoro_prefetch(engine, request, upcoming, gen)
        else:
            ok = _stream_kokoro_chunks(engine, job, request, push_chunk)
            if not ok or not opened:
                return False
            _kokoro_player.mark_done(done_event)
            # Start prefetching immediately after synthesis completes while audio plays out.
            _schedule_kokoro_prefetch(engine, request, upcoming, gen)

        while not done_event.wait(poll):
            if job["stop"].is_set() or shutting_down:
                with playback_lock:
                    with lock:
                        still_owner = current is None or current is job
                    if still_owner:
                        _kokoro_player.clear()
                return False
        return not job["stop"].is_set()

    # Fallback path for environments/mocks without sd.OutputStream.
    audio_rate = take_prefetch(key)
    if audio_rate is None:
        audio_rate, _ = _await_inflight_kokoro(job, key, poll)
        if job["stop"].is_set():
            return False
    if audio_rate is None:
        with synth_lock:
            if job["stop"].is_set():
                return False
            audio_rate = engine.create(
                request["text"], voice=request["voice"], speed=request["speed"]
            )
    audio, rate = audio_rate
    with playback_lock:
        if job["stop"].is_set():
            return False
        sd.play(audio, rate)
    _schedule_kokoro_prefetch(engine, request, upcoming, gen)
    while True:
        stream = sd.get_stream()
        if not stream or not stream.active:
            break
        if job["stop"].wait(poll):
            with playback_lock:
                with lock:
                    still_owner = current is None or current is job
                if still_owner:
                    sd.stop()
            return False
    return not job["stop"].is_set()


def edge_rate(speed):
    return f"{(speed - 1) * 100:+.0f}%"


def edge_finished(job, process):
    code = process.wait()
    if job["stop"].is_set():
        return False
    if code != 0:
        raise RuntimeError(
            f"Audio player failed (exit {code}); check mpv/ffplay and audio output"
        )
    return True


def _resolve_edge_player():
    configured = config.get("edge_player") or "auto"
    if configured == "auto":
        player = shutil.which("mpv") or shutil.which("ffplay")
    else:
        player = shutil.which(configured) or (
            configured
            if os.path.isfile(configured) and os.access(configured, os.X_OK)
            else None
        )
    if not player:
        hint = (
            "Install mpv or ffplay for Edge TTS playback"
            if configured == "auto"
            else f"Configured Edge TTS player not found: {configured}"
        )
        raise RuntimeError(hint)
    custom_args = config.get("edge_player_args")
    if isinstance(custom_args, list) and custom_args:
        return [player, *[str(a) for a in custom_args]]
    if os.path.basename(player).startswith("mpv"):
        return [player, "--no-video", "--really-quiet", "-"]
    return [player, "-nodisp", "-autoexit", "-loglevel", "quiet", "-"]


def play_edge(job, request):
    try:
        import edge_tts
    except ImportError as exc:
        raise RuntimeError("Edge TTS is not installed (pip install edge-tts)") from exc
    args = _resolve_edge_player()
    if job["stop"].is_set():
        return False
    process = subprocess.Popen(
        args,
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    with lock:
        if job["stop"].is_set():
            should_abort = True
        else:
            job["process"] = process
            should_abort = False
    if should_abort:
        _close_process(process)
        return False
    text, speed = request["text"], request["speed"]
    cached = take_prefetch(key_for(request, text))
    if cached is not None:
        try:
            process.stdin.write(cached)
        except (BrokenPipeError, OSError):
            pass
        finally:
            try:
                process.stdin.close()
            except (BrokenPipeError, OSError, ValueError):
                pass
        return edge_finished(job, process)
    timeout = config["edge_timeout_sec"]
    upcoming = prefetch_texts(request)
    if upcoming:

        def prefetch():
            async def collect(next_text):
                data = bytearray()
                async for part in edge_tts.Communicate(
                    next_text, request["voice"], rate=edge_rate(speed)
                ).stream():
                    if job["stop"].is_set() or shutting_down:
                        return None
                    if part.get("type") == "audio":
                        data.extend(part["data"])
                        if len(data) > MAX_PREFETCH_BYTES:
                            return None
                return bytes(data)

            for next_text in upcoming:
                if job["stop"].is_set() or shutting_down:
                    return
                key = key_for(request, next_text)
                if has_prefetch(key):
                    continue
                try:
                    value = asyncio.run(
                        asyncio.wait_for(collect(next_text), timeout=timeout)
                    )
                    if value is not None:
                        store_prefetch(job, key, value)
                except Exception:
                    pass

        _schedule_prefetch(prefetch)

    async def stream():
        try:
            async for part in edge_tts.Communicate(
                text, request["voice"], rate=edge_rate(speed)
            ).stream():
                if job["stop"].is_set():
                    break
                if part.get("type") == "audio":
                    process.stdin.write(part["data"])
                    process.stdin.flush()
        except BrokenPipeError:
            pass
        finally:
            try:
                process.stdin.close()
            except (BrokenPipeError, OSError, ValueError):
                pass

    try:
        asyncio.run(asyncio.wait_for(stream(), timeout=timeout))
    except Exception:
        _close_process(process)
        raise
    return edge_finished(job, process)


def run(job, request):
    try:
        ok = (
            play_kokoro(job, request)
            if request["engine"] == "kokoro"
            else play_edge(job, request)
        )
        if ok and not job["stop"].is_set():
            emit({"event": "done", "id": request.get("id")})
    except Exception as exc:
        if not job["stop"].is_set():
            emit({"event": "error", "id": request.get("id"), "message": str(exc)})
    finally:
        with lock:
            if current is job:
                current = None


def fail(request, message):
    emit(
        {
            "event": "error",
            "id": request.get("id") if isinstance(request, dict) else None,
            "message": message,
        }
    )


def apply_config(request):
    global kokoro, kokoro_loaded_paths
    if "prefetch_count" in request:
        val = request["prefetch_count"]
        if isinstance(val, bool) or not isinstance(val, int) or not (0 <= val <= 5):
            fail(request, "Invalid prefetch_count")
            return
        config["prefetch_count"] = val
        if val == 0:
            _clear_pending_prefetch()
            with prefetch_lock:
                prefetched.clear()
    for key, lo, hi in [
        ("speed_min", 0.5, 1.0),
        ("speed_max", 1.0, 3.0),
        ("poll_interval_sec", 0.005, 0.5),
        ("player_kill_timeout_sec", 0.5, 10.0),
        ("edge_timeout_sec", 2.0, 120.0),
    ]:
        if key in request:
            val = request[key]
            if (
                isinstance(val, bool)
                or not isinstance(val, (int, float))
                or not math.isfinite(val)
                or not (lo <= val <= hi)
            ):
                fail(request, f"Invalid {key}")
                return
            config[key] = float(val)
    if config["speed_min"] >= config["speed_max"]:
        config["speed_min"], config["speed_max"] = 0.5, 3.0
    paths_changed = False
    for key in ("kokoro_model_dir", "kokoro_model_path", "kokoro_voices_path"):
        if key in request:
            val = request[key]
            if val is not None and (not isinstance(val, str) or not val.strip()):
                fail(request, f"Invalid {key}")
                return
            new_val = val.strip() if isinstance(val, str) else None
            if config.get(key) != new_val:
                config[key] = new_val
                paths_changed = True
    if paths_changed:
        with kokoro_lock:
            kokoro = None
            kokoro_loaded_paths = None
    if "edge_player" in request:
        val = request["edge_player"]
        if not isinstance(val, str) or not val.strip():
            fail(request, "Invalid edge_player")
            return
        config["edge_player"] = val.strip()
    if "edge_player_args" in request:
        val = request["edge_player_args"]
        if val is not None and (
            not isinstance(val, list) or any(not isinstance(a, str) for a in val)
        ):
            fail(request, "Invalid edge_player_args")
            return
        config["edge_player_args"] = val


def handle(line):
    global current
    if shutting_down:
        return
    try:
        request = json.loads(line)
    except json.JSONDecodeError as exc:
        emit({"event": "error", "id": None, "message": f"Invalid JSON: {exc.msg}"})
        return
    if not isinstance(request, dict):
        fail(request, "Command must be a JSON object")
        return
    cmd = request.get("cmd")
    if cmd == "stop":
        stop()
        with prefetch_lock:
            prefetched.clear()
        return
    if cmd == "config":
        apply_config(request)
        return
    if cmd != "play":
        fail(request, f"Unknown command: {cmd}")
        return
    if request.get("engine") not in ENGINES:
        fail(request, "Unsupported engine; use kokoro or edge-tts")
        return
    if not isinstance(request.get("text"), str) or not request["text"].strip():
        fail(request, "No text to speak")
        return
    if not isinstance(request.get("voice"), str) or not request["voice"].strip():
        fail(request, "Missing voice")
        return
    speed = request.get("speed", 1)
    if (
        isinstance(speed, bool)
        or not isinstance(speed, (int, float))
        or not math.isfinite(speed)
        or not (config["speed_min"] <= speed <= config["speed_max"])
    ):
        fail(request, "Invalid speed")
        return
    upcoming = request.get("next_texts")
    if upcoming is not None and (
        not isinstance(upcoming, list) or any(not isinstance(t, str) for t in upcoming)
    ):
        fail(request, "Invalid next_texts")
        return
    legacy = request.get("next_text")
    if legacy is not None and not isinstance(legacy, str):
        fail(request, "Invalid next_text")
        return
    request["speed"] = round(float(speed), 2)
    is_advance = (
        request.get("reason") == "advance" and request.get("engine") == "kokoro"
    )
    stop(preserve_stream=is_advance, preserve_prefetch=is_advance)
    if shutting_down:
        return
    with prefetch_lock:
        gen = prefetch_gen
    job = {"stop": threading.Event(), "process": None, "prefetch_gen": gen}
    with lock:
        current = job
    threading.Thread(target=run, args=(job, request), daemon=True).start()


def shutdown(_signum, _frame):
    global shutting_down
    shutting_down = True
    raise SystemExit(0)


def main():
    signal.signal(signal.SIGTERM, shutdown)
    signal.signal(signal.SIGINT, shutdown)
    try:
        while not shutting_down:
            line = sys.stdin.readline(MAX_LINE_BYTES + 1)
            if not line:
                break
            if len(line) > MAX_LINE_BYTES and not line.endswith("\n"):
                while True:
                    chunk = sys.stdin.readline(MAX_LINE_BYTES)
                    if not chunk or chunk.endswith("\n"):
                        break
                emit(
                    {"event": "error", "id": None, "message": "Request line too large"}
                )
                continue
            handle(line)
    finally:
        stop()
        _kokoro_player.close()


if __name__ == "__main__":
    main()
