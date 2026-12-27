# Popcorn Native — Android Phone & TV (Universal APK)

Single universal Android APK (`arm64-v8a`, `armeabi-v7a`, `x86_64`, Android 7.0+ / `minSdk 24`) that installs and runs on **both Android phones/tablets and Android TV / Google TV**.

## Features
- **Full built-in torrent engine:** `libtorrent4j` `2.1.0-39` with DHT/LSD/UPnP/NAT-PMP, sequential piece prioritization, seek-aware readahead, and a local `127.0.0.1` HTTP Range `206` server running inside a Foreground Service (keeps streaming alive when switching to VLC/MX/mpv).
- **Phone + TV in one APK:**
  - `LAUNCHER` (phone/tablet) + `LEANBACK_LAUNCHER` with banner (Android TV / Google TV home screen).
  - Responsive narrow-screen CSS for phones (`max-width: 760px`).
  - TV 10-foot scaling (`tv-mode` auto-enabled on TV devices), bright focus outlines, full D-pad arrow/Enter/Back navigation, and remote Play/Pause + ±15s seek in the internal player.
- **Players:** Internal HTML5 `<video>` overlay + external intents for **VLC**, **mpv**, **Just Player**, **MX Player / Pro**, **Nova Video Player**, **Kodi**, custom package ID, and **Android Video Chooser**.
- **First-run setup:** Open **Settings** (gear icon) once and paste a free TMDB v3 API key (saved locally on the device). Direct **Torrents...** search (`apibay.org`, `yts.pw`, `subsplease.org`) and `magnet:` playback work immediately without a TMDB key.
- **Auto cleanup:** Stopping a stream removes the temporary torrent files from app cache (`DELETE_FILES`) so phone/TV storage stays clean.

## Build in the Cloud (GitHub Actions)
This folder is built automatically by [`.github/workflows/build-all.yml`](../.github/workflows/build-all.yml) (`05 - Android Phone & TV (.apk)` job on `ubuntu-latest`). Download the `popcorn-native-android-apk` artifact and extract `app-debug.apk`.

## Install (Sideload)
- **Android Phone:** Copy `app-debug.apk` to the phone, open it, and allow installing from your file manager/browser.
- **Android TV / Google TV (via `adb`):**
  ```powershell
  adb connect <TV_IP>:5555
  adb install -r app-debug.apk
  ```
  (Enable *Developer Options → USB/Network Debugging* on the TV first.)
