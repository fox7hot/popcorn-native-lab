import json
import mimetypes
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

try:
    import libtorrent as lt
except Exception as e:
    lt = None
    LT_IMPORT_ERROR = str(e)
else:
    LT_IMPORT_ERROR = ""

try:
    import webview
except Exception as e:
    webview = None
    WV_IMPORT_ERROR = str(e)
else:
    WV_IMPORT_ERROR = ""

APP_NAME = "Popcorn Native (Python + WebView2)"
VIDEO_EXTS = (".mkv", ".mp4", ".m4v", ".avi", ".mov", ".wmv", ".webm")

BASE_DIR = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent))
SHARED_UI_DIR = BASE_DIR / "shared-ui"
if not SHARED_UI_DIR.exists():
    SHARED_UI_DIR = Path(__file__).resolve().parent.parent / "shared-ui"

DATA_DIR = Path(os.environ.get("LOCALAPPDATA") or Path.home()) / "PopcornNative" / "python"
DATA_DIR.mkdir(parents=True, exist_ok=True)
SETTINGS_PATH = DATA_DIR / "settings.json"
STATE_PATH = DATA_DIR / "state.json"


def read_json_file(path: Path, default: dict) -> dict:
    try:
        if path.exists():
            return json.loads(path.read_text(encoding="utf-8"))
    except Exception:
        pass
    return dict(default)


def write_json_file(path: Path, data: dict) -> None:
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2), encoding="utf-8")
    tmp.replace(path)


def autodetect_tmdb_key() -> str:
    env_key = os.environ.get("TMDB_API_KEY", "").strip()
    if env_key:
        return env_key
    local_app = os.environ.get("LOCALAPPDATA", "")
    if local_app:
        pt_settings = Path(local_app) / "Popcorn-Time" / "src" / "app" / "settings.js"
        if pt_settings.exists():
            try:
                txt = pt_settings.read_text(encoding="utf-8", errors="ignore")
                m = re.search(r"tmdb\s*:\s*\{[^}]*api_key\s*:\s*['\"]([a-fA-F0-9]{16,64})['\"]", txt)
                if m:
                    return m.group(1)
            except Exception:
                pass
    return ""


def load_settings() -> dict:
    defaults = {
        "tmdbKey": "",
        "torrentioBase": "https://torrentio.strem.fun/",
        "defaultPlayer": "internal",
        "customPlayerPath": "",
        "downloadDir": "",
    }
    saved = read_json_file(SETTINGS_PATH, defaults)
    merged = dict(defaults)
    merged.update(saved)
    if not merged.get("tmdbKey"):
        merged["tmdbKey"] = autodetect_tmdb_key()
    return merged


def save_settings(payload: dict) -> dict:
    current = read_json_file(SETTINGS_PATH, {})
    for k in ("tmdbKey", "torrentioBase", "defaultPlayer", "customPlayerPath", "downloadDir"):
        if k in payload:
            current[k] = str(payload[k] or "").strip()
    write_json_file(SETTINGS_PATH, current)
    return load_settings()


def detect_players(settings: dict) -> list:
    players = [{"id": "internal", "name": "Internal Player (HTML5)", "path": ""}]
    pf = os.environ.get("ProgramFiles", r"C:\Program Files")
    pf86 = os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")
    local = os.environ.get("LOCALAPPDATA", "")
    candidates = [
        ("vlc", "VLC", [
            os.path.join(pf, r"VideoLAN\VLC\vlc.exe"),
            os.path.join(pf86, r"VideoLAN\VLC\vlc.exe"),
            shutil.which("vlc") or "",
        ]),
        ("mpv", "mpv", [
            os.path.join(pf, r"mpv\mpv.exe"),
            os.path.join(pf, r"mpv-player\mpv.exe"),
            os.path.join(local, r"Programs\mpv\mpv.exe"),
            shutil.which("mpv") or "",
        ]),
        ("mpvnet", "mpv.net", [
            os.path.join(pf, r"mpv.net\mpvnet.exe"),
            os.path.join(local, r"Programs\mpv.net\mpvnet.exe"),
        ]),
        ("mpc-hc", "MPC-HC", [
            os.path.join(pf, r"MPC-HC\mpc-hc64.exe"),
            os.path.join(pf, r"K-Lite Codec Pack\MPC-HC64\mpc-hc64.exe"),
            os.path.join(pf86, r"MPC-HC\mpc-hc.exe"),
        ]),
        ("mpc-be", "MPC-BE", [
            os.path.join(pf, r"MPC-BE x64\mpc-be64.exe"),
            os.path.join(pf86, r"MPC-BE\mpc-be.exe"),
        ]),
        ("potplayer", "PotPlayer", [
            os.path.join(pf, r"DAUM\PotPlayer\PotPlayerMini64.exe"),
        ]),
    ]
    for pid, name, paths in candidates:
        for p in paths:
            if p and os.path.isfile(p):
                players.append({"id": pid, "name": name, "path": p})
                break
    custom = (settings.get("customPlayerPath") or "").strip()
    if custom and os.path.isfile(custom):
        players.append({"id": "custom", "name": f"Custom ({Path(custom).name})", "path": custom})
    return players


def launch_external_player(player_id: str, url: str, title: str, settings: dict) -> bool:
    for p in detect_players(settings):
        if p["id"] == player_id and p["path"]:
            args = [p["path"]]
            if player_id == "vlc":
                args.extend(["--no-video-title-show", f"--meta-title={title}", url])
            elif player_id in ("mpv", "mpvnet"):
                args.extend([f"--force-media-title={title}", url])
            else:
                args.append(url)
            subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            return True
    return False


class TorrentStreamer:
    def __init__(self):
        self.lock = threading.Lock()
        self.session = None
        self.handle = None
        self.file_index = 0
        self.file_path = None
        self.file_length = 0
        self.file_offset = 0
        self.piece_length = 0
        self.title = ""
        self.status_text = "Idle"
        self.active = False
        self.temp_dir = ""
        self.port = 0
        self.token = 0

    def _ensure_session(self):
        if lt is None:
            raise RuntimeError(f"libtorrent unavailable: {LT_IMPORT_ERROR}")
        if self.session is None:
            params = {
                "listen_interfaces": "0.0.0.0:0,[::]:0",
                "enable_dht": True,
                "enable_lsd": True,
                "enable_upnp": True,
                "enable_natpmp": True,
                "alert_mask": lt.alert.category_t.error_notification | lt.alert.category_t.status_notification,
            }
            self.session = lt.session(params)

    def stop(self):
        with self.lock:
            self.token += 1
            self.active = False
            self.status_text = "Stopped"
            self.file_path = None
            self.file_length = 0
            if self.session and self.handle:
                try:
                    self.session.remove_torrent(self.handle)
                except Exception:
                    pass
            self.handle = None

    def start(self, magnet: str, title: str, preferred_file: str, download_dir: str, port: int) -> dict:
        self.stop()
        self._ensure_session()
        with self.lock:
            self.token += 1
            my_token = self.token
            self.port = port
            self.title = title or "Stream"
            self.active = True
            self.status_text = "Fetching metadata..."
            save_path = download_dir or os.path.join(tempfile.gettempdir(), "PopcornNativeStream")
            os.makedirs(save_path, exist_ok=True)
            self.temp_dir = save_path

            atp = lt.parse_magnet_uri(magnet)
            atp.save_path = save_path
            atp.flags |= lt.torrent_flags.sequential_download
            h = self.session.add_torrent(atp)
            self.handle = h

        # Wait up to 45s for metadata
        deadline = time.time() + 45.0
        while time.time() < deadline:
            with self.lock:
                if self.token != my_token or not self.handle:
                    raise RuntimeError("Stream cancelled")
                has_meta = h.status().has_metadata
            if has_meta:
                break
            time.sleep(0.25)

        if not h.status().has_metadata:
            raise RuntimeError("Timed out waiting for torrent metadata (check seeders/network)")

        info = h.torrent_file()
        files = info.files()
        chosen_idx = 0
        best_size = -1
        pref_norm = (preferred_file or "").replace("\\", "/").lower()
        for i in range(files.num_files()):
            fp = files.file_path(i).replace("\\", "/")
            fl = files.file_size(i)
            if pref_norm and fp.lower().endswith(pref_norm):
                chosen_idx = i
                best_size = fl
                break
            if fp.lower().endswith(VIDEO_EXTS) and fl > best_size:
                chosen_idx = i
                best_size = fl
        if best_size < 0:
            for i in range(files.num_files()):
                fl = files.file_size(i)
                if fl > best_size:
                    chosen_idx = i
                    best_size = fl

        # Prioritize only the chosen video file and its leading pieces
        prios = [0] * files.num_files()
        prios[chosen_idx] = 7
        h.prioritize_files(prios)

        req = files.map_file(chosen_idx, 0, min(files.file_size(chosen_idx), max(1, info.piece_length())))
        first_piece = req.piece
        num_pieces = info.num_pieces()
        for p in range(first_piece, min(num_pieces, first_piece + 12)):
            h.piece_priority(p, 7)
            h.set_piece_deadline(p, (p - first_piece) * 150)

        rel_path = files.file_path(chosen_idx)
        full_path = os.path.join(save_path, rel_path)
        with self.lock:
            self.file_index = chosen_idx
            self.file_path = full_path
            self.file_length = files.file_size(chosen_idx)
            self.file_offset = files.file_offset(chosen_idx)
            self.piece_length = info.piece_length()
            self.status_text = "Buffering..."

        stream_url = f"http://127.0.0.1:{port}/stream/{chosen_idx}/{urllib.parse.quote(os.path.basename(rel_path))}"
        return {"streamUrl": stream_url, "fileName": os.path.basename(rel_path), "size": self.file_length}

    def get_status(self) -> dict:
        with self.lock:
            if not self.active or not self.handle:
                return {"active": False, "status": "Idle", "progress": 0, "downloadRate": 0, "peers": 0}
            st = self.handle.status()
            return {
                "active": True,
                "status": "Streaming" if st.progress > 0.02 else self.status_text,
                "progress": round(st.progress * 100.0, 2),
                "downloadRate": int(st.download_rate),
                "peers": int(st.num_peers),
                "seeds": int(st.num_seeds),
                "title": self.title,
            }

    def wait_for_bytes(self, start: int, length: int, timeout: float = 30.0) -> bool:
        with self.lock:
            h = self.handle
            pl = self.piece_length
            fo = self.file_offset
            tok = self.token
        if not h or pl <= 0:
            return False
        abs_start = fo + start
        abs_end = fo + max(start, start + length - 1)
        p_start = abs_start // pl
        p_end = abs_end // pl
        info = h.torrent_file()
        num_pieces = info.num_pieces()
        p_end = min(p_end, num_pieces - 1)

        # Boost priority for requested range + readahead window
        ahead_end = min(num_pieces - 1, p_end + 8)
        for p in range(p_start, ahead_end + 1):
            try:
                if not h.have_piece(p):
                    h.piece_priority(p, 7)
                    h.set_piece_deadline(p, max(0, (p - p_start) * 120))
            except Exception:
                pass

        deadline = time.time() + timeout
        while time.time() < deadline:
            with self.lock:
                if self.token != tok or not self.active:
                    return False
            all_have = True
            for p in range(p_start, p_end + 1):
                if not h.have_piece(p):
                    all_have = False
                    break
            if all_have:
                return True
            time.sleep(0.15)
        return False


STREAMER = TorrentStreamer()
SERVER_PORT = 0


class Handler(BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        return

    def _send_json(self, code: int, data: dict):
        body = json.dumps(data).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _read_json(self) -> dict:
        length = int(self.headers.get("Content-Length") or "0")
        if length <= 0:
            return {}
        raw = self.rfile.read(length)
        return json.loads(raw.decode("utf-8"))

    def do_GET(self):
        parsed = urllib.parse.urlparse(self.path)
        p = parsed.path

        if p == "/api/health":
            return self._send_json(200, {
                "ok": True,
                "appName": APP_NAME,
                "engine": "libtorrent" if lt else "no-libtorrent",
            })
        if p == "/api/settings":
            return self._send_json(200, load_settings())
        if p == "/api/players":
            return self._send_json(200, {"players": detect_players(load_settings())})
        if p == "/api/state":
            return self._send_json(200, read_json_file(STATE_PATH, {"bookmarks": [], "watched": []}))
        if p == "/api/stream-status":
            return self._send_json(200, STREAMER.get_status())
        if p.startswith("/stream/"):
            return self._handle_stream()

        # Static shared UI
        rel = "index.html" if p == "/" else p.lstrip("/")
        target = (SHARED_UI_DIR / rel).resolve()
        if SHARED_UI_DIR.resolve() not in target.parents and target != SHARED_UI_DIR.resolve():
            return self._send_json(403, {"error": "Forbidden"})
        if not target.is_file():
            return self._send_json(404, {"error": "Not found"})
        ctype = mimetypes.guess_type(str(target))[0] or "application/octet-stream"
        data = target.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        parsed = urllib.parse.urlparse(self.path)
        p = parsed.path
        try:
            body = self._read_json()
        except Exception as e:
            return self._send_json(400, {"error": f"Invalid JSON: {e}"})

        if p == "/api/settings":
            return self._send_json(200, save_settings(body))
        if p == "/api/state":
            state = {
                "bookmarks": body.get("bookmarks", []),
                "watched": body.get("watched", []),
            }
            write_json_file(STATE_PATH, state)
            return self._send_json(200, state)
        if p == "/api/stop":
            STREAMER.stop()
            return self._send_json(200, {"ok": True})
        if p == "/api/play":
            magnet = (body.get("magnet") or "").strip()
            title = (body.get("title") or "Stream").strip()
            pref = (body.get("preferredFile") or "").strip()
            player = (body.get("player") or "internal").strip()
            settings = load_settings()
            if not magnet:
                return self._send_json(400, {"error": "Missing magnet URI"})
            try:
                # If switching player on the currently active stream, reuse it
                if player != "internal" and STREAMER.active and STREAMER.file_path:
                    url = f"http://127.0.0.1:{SERVER_PORT}/stream/{STREAMER.file_index}/{urllib.parse.quote(os.path.basename(STREAMER.file_path))}"
                    if STREAMER.title == title and launch_external_player(player, url, title, settings):
                        return self._send_json(200, {"ok": True, "streamUrl": url, "player": player})

                res = STREAMER.start(magnet, title, pref, settings.get("downloadDir", ""), SERVER_PORT)
                if player != "internal":
                    ok = launch_external_player(player, res["streamUrl"], title, settings)
                    if not ok:
                        return self._send_json(400, {"error": f"Player '{player}' not found"})
                res["ok"] = True
                res["player"] = player
                return self._send_json(200, res)
            except Exception as e:
                return self._send_json(500, {"error": str(e)})

        return self._send_json(404, {"error": "Not found"})

    def _handle_stream(self):
        with STREAMER.lock:
            fp = STREAMER.file_path
            total = STREAMER.file_length
        if not fp or total <= 0:
            return self._send_json(404, {"error": "No active stream"})

        range_hdr = self.headers.get("Range")
        start = 0
        end = total - 1
        status = 200
        if range_hdr and range_hdr.startswith("bytes="):
            spec = range_hdr[6:].split(",")[0].strip()
            s_part, e_part = (spec.split("-", 1) + [""])[:2]
            if s_part:
                start = int(s_part)
            if e_part:
                end = min(total - 1, int(e_part))
            elif s_part == "" and e_part:
                start = max(0, total - int(e_part))
            if start >= total or start > end:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{total}")
                self.end_headers()
                return
            status = 206

        ctype = mimetypes.guess_type(fp)[0] or "video/mp4"
        if fp.lower().endswith(".mkv"):
            ctype = "video/x-matroska"

        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(end - start + 1))
        if status == 206:
            self.send_header("Content-Range", f"bytes {start}-{end}/{total}")
        self.end_headers()

        chunk_size = 256 * 1024
        pos = start
        try:
            while pos <= end and STREAMER.active:
                to_read = min(chunk_size, end - pos + 1)
                if not STREAMER.wait_for_bytes(pos, to_read, timeout=30.0):
                    break
                if not os.path.exists(fp):
                    break
                with open(fp, "rb") as f:
                    f.seek(pos)
                    buf = f.read(to_read)
                if not buf:
                    break
                self.wfile.write(buf)
                pos += len(buf)
        except (BrokenPipeError, ConnectionResetError, OSError):
            return


def start_server() -> int:
    global SERVER_PORT
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]
    sock.close()
    SERVER_PORT = port
    httpd = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    t = threading.Thread(target=httpd.serve_forever, daemon=True)
    t.start()
    return port


def main():
    # Avoid Windows WPAD proxy auto-detection stalling WebView2 on 127.0.0.1
    os.environ.setdefault("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "--no-proxy-server")
    port = start_server()
    url = f"http://127.0.0.1:{port}/"
    if "--headless-test" in sys.argv:
        print(f"READY {url}", flush=True)
        time.sleep(2)
        return
    if webview is None:
        print(f"pywebview not installed ({WV_IMPORT_ERROR}). Opening in default browser: {url}")
        import webbrowser
        webbrowser.open(url)
        try:
            while True:
                time.sleep(1)
        except KeyboardInterrupt:
            pass
        return

    window = webview.create_window(
        APP_NAME,
        url,
        width=1280,
        height=780,
        min_size=(900, 560),
        background_color="#0f1117",
    )
    try:
        webview.start(gui="edgechromium")
    finally:
        STREAMER.stop()


if __name__ == "__main__":
    main()
