# Popcorn Native Lab

Four lightweight rebuilds of the Popcorn Time streaming workflow so you can compare launch speed, RAM usage, disk size, and UI feel side by side—**with zero heavy local compilers needed** (GitHub Actions compiles all Windows `.exe` binaries on `windows-latest` runners).

## Apps Included

| Folder | Stack | UI | Torrent Engine | Players |
| --- | --- | --- | --- | --- |
| [`01-python-webview`](01-python-webview) | Python 3.12 + `pywebview` | Shared WebView2 UI | `libtorrent` | Internal HTML5 `<video>`, VLC, mpv, MPC-HC, PotPlayer, Custom |
| [`02-go-wails`](02-go-wails) | Go + Wails v2 (`CGO_ENABLED=0`) | Shared WebView2 UI | `anacrolix/torrent` | Internal HTML5 `<video>`, VLC, mpv, MPC-HC, PotPlayer, Custom |
| [`03-rust-tauri`](03-rust-tauri) | Rust + Tauri v2 | Shared WebView2 UI | `librqbit` v9 | Internal HTML5 `<video>`, VLC, mpv, MPC-HC, PotPlayer, Custom |
| [`04-rust-egui`](04-rust-egui) | Pure Native Rust (`eframe`/`egui`) | Native GPU UI (no WebView) | `librqbit` v9 | VLC, mpv, MPC-HC, PotPlayer, Custom, Default Handler |
| [`05-android-apk`](05-android-apk) | Kotlin + Android WebView + Leanback | Shared UI + Phone CSS + TV D-pad | `libtorrent4j` 2.1 | Internal HTML5 `<video>`, VLC, mpv, Just Player, MX, Nova, Kodi, Chooser |

All four support:
- **Movies / Series / Anime** via live TMDB + Cinemeta + Torrentio (with `yts.pw` & `eztvx.to` fallbacks in the shared WebView2 apps).
- **Direct `Torrents...` search bar** (`apibay.org`, `yts.pw`, and `subsplease.org` in the WebView2 apps; `apibay.org` and `yts.pw` in `egui`).
- **On-demand episode streams**, **Bookmarks**, **Watched history**, and **live buffering stats**.
- **Zero hardcoded API keys** — set `TMDB_API_KEY` env var, enter a free TMDB v3 key in **Settings**, or let the apps auto-read Popcorn Time's existing `src/app/settings.js` if installed locally.

## Run Locally Right Now (Python + WebView2)

```powershell
cd 01-python-webview
.\run.bat
```

## Build All 4 `.exe` Binaries in the Cloud (GitHub Actions)

1. Push this repo to GitHub (private or public).
2. Open the **Actions** tab → **Build All Popcorn Native Apps**.
3. Once finished, download all 4 Windows `.exe` artifacts:
   - `popcorn-native-python-windows`
   - `popcorn-native-go-wails-windows`
   - `popcorn-native-rust-tauri-windows`
   - `popcorn-native-rust-egui-windows`
   - `popcorn-native-android-apk` (universal APK for Android phones & Android TV / Google TV)

> **Tip:** On older PCs with limited RAM (e.g., 4 GB), compare **04 (Rust + egui)** and **02 (Go + Wails)** first — both use minimal memory and launch almost instantly.

## Player Note
In the WebView2 apps (`01`, `02`, `03`), the **Internal Player** handles MP4/H.264/AAC well, while **VLC** or **mpv** handles 4K/MKV/HEVC/AC3/multi-audio tracks natively. You can switch to your external player right from the player dropdown or the **Open in External Player** button while streaming.
