#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};
use librqbit::api::{Api, TorrentIdOrHash};
use librqbit::http_api::{HttpApi, HttpApiOptions};
use librqbit::{AddTorrent, AddTorrentOptions, DhtSessionConfig, Session, SessionOptions};
use librqbit_dualstack_sockets::TcpListener as RqTcpListener;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tauri::{WebviewUrl, WebviewWindowBuilder};
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex;

const PREBUFFER_TARGET_BYTES: u64 = 2 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const INDEX_HTML: &str = include_str!("../../shared-ui/index.html");
const STYLES_CSS: &str = include_str!("../../shared-ui/styles.css");
const APP_JS: &str = include_str!("../../shared-ui/app.js");

const APP_NAME: &str = "Popcorn Native (Rust + Tauri v2)";
const VIDEO_EXTS: &[&str] = &[".mkv", ".mp4", ".m4v", ".avi", ".mov", ".wmv", ".webm"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    #[serde(default)]
    tmdb_key: String,
    #[serde(default = "default_torrentio")]
    torrentio_base: String,
    #[serde(default = "default_player")]
    default_player: String,
    #[serde(default)]
    custom_player_path: String,
    #[serde(default)]
    download_dir: String,
}

fn default_torrentio() -> String {
    "https://torrentio.strem.fun/".to_string()
}

fn default_player() -> String {
    "internal".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tmdb_key: String::new(),
            torrentio_base: default_torrentio(),
            default_player: default_player(),
            custom_player_path: String::new(),
            download_dir: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UserState {
    #[serde(default)]
    bookmarks: Vec<Value>,
    #[serde(default)]
    watched: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
struct PlayerInfo {
    id: String,
    name: String,
    path: String,
}

#[derive(Default)]
struct EngineInner {
    rqbit_api: Option<Api>,
    rqbit_port: u16,
    active_id: Option<usize>,
    active_file_idx: usize,
    active_title: String,
    active_magnet: String,
    active_stream_url: String,
    buffering: bool,
    buffer_got: u64,
    buffer_target: u64,
}

struct AppState {
    engine: Mutex<EngineInner>,
    stream_gen: Arc<AtomicU64>,
}

fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    let dir = PathBuf::from(base).join("PopcornNative").join("rust-tauri");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn autodetect_tmdb_key() -> String {
    if let Ok(k) = std::env::var("TMDB_API_KEY") {
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("Popcorn-Time")
            .join("src")
            .join("app")
            .join("settings.js");
        if let Ok(txt) = std::fs::read_to_string(p) {
            // Simple parser matching: tmdb: { ... api_key: '...' }
            if let Some(pos) = txt.find("tmdb") {
                let tail = &txt[pos..];
                if let Some(ak) = tail.find("api_key") {
                    let after = &tail[ak + 7..];
                    for quote in ['\'', '"'] {
                        if let Some(s) = after.find(quote) {
                            let rest = &after[s + 1..];
                            if let Some(e) = rest.find(quote) {
                                let candidate = &rest[..e];
                                if candidate.len() >= 16 && candidate.chars().all(|c| c.is_ascii_hexdigit()) {
                                    return candidate.to_string();
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    String::new()
}

fn load_settings() -> Settings {
    let path = data_dir().join("settings.json");
    let mut s = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Settings>(&t).ok())
        .unwrap_or_default();
    if s.torrentio_base.trim().is_empty() {
        s.torrentio_base = default_torrentio();
    }
    if s.default_player.trim().is_empty() {
        s.default_player = default_player();
    }
    if s.tmdb_key.trim().is_empty() {
        s.tmdb_key = autodetect_tmdb_key();
    }
    s
}

fn save_settings(s: &Settings) {
    if let Ok(json) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(data_dir().join("settings.json"), json);
    }
}

fn load_user_state() -> UserState {
    std::fs::read_to_string(data_dir().join("state.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<UserState>(&t).ok())
        .unwrap_or_default()
}

fn save_user_state(st: &UserState) {
    if let Ok(json) = serde_json::to_string_pretty(st) {
        let _ = std::fs::write(data_dir().join("state.json"), json);
    }
}

fn detect_players(settings: &Settings) -> Vec<PlayerInfo> {
    let mut out = vec![PlayerInfo {
        id: "internal".into(),
        name: "Internal Player (HTML5)".into(),
        path: String::new(),
    }];
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();

    let candidates: Vec<(&str, &str, Vec<PathBuf>)> = vec![
        ("vlc", "VLC", vec![
            PathBuf::from(&pf).join(r"VideoLAN\VLC\vlc.exe"),
            PathBuf::from(&pf86).join(r"VideoLAN\VLC\vlc.exe"),
        ]),
        ("mpv", "mpv", vec![
            PathBuf::from(&pf).join(r"mpv\mpv.exe"),
            PathBuf::from(&pf).join(r"mpv-player\mpv.exe"),
            PathBuf::from(&local).join(r"Programs\mpv\mpv.exe"),
        ]),
        ("mpvnet", "mpv.net", vec![
            PathBuf::from(&pf).join(r"mpv.net\mpvnet.exe"),
            PathBuf::from(&local).join(r"Programs\mpv.net\mpvnet.exe"),
        ]),
        ("mpc-hc", "MPC-HC", vec![
            PathBuf::from(&pf).join(r"MPC-HC\mpc-hc64.exe"),
            PathBuf::from(&pf).join(r"K-Lite Codec Pack\MPC-HC64\mpc-hc64.exe"),
            PathBuf::from(&pf86).join(r"MPC-HC\mpc-hc.exe"),
        ]),
        ("mpc-be", "MPC-BE", vec![
            PathBuf::from(&pf).join(r"MPC-BE x64\mpc-be64.exe"),
            PathBuf::from(&pf86).join(r"MPC-BE\mpc-be.exe"),
        ]),
        ("potplayer", "PotPlayer", vec![
            PathBuf::from(&pf).join(r"DAUM\PotPlayer\PotPlayerMini64.exe"),
        ]),
    ];

    for (id, name, paths) in candidates {
        if let Some(found) = paths.into_iter().find(|p| p.is_file()) {
            out.push(PlayerInfo {
                id: id.into(),
                name: name.into(),
                path: found.to_string_lossy().into_owned(),
            });
        }
    }
    if !settings.custom_player_path.trim().is_empty() {
        let cp = Path::new(settings.custom_player_path.trim());
        if cp.is_file() {
            let fname = cp.file_name().and_then(|s| s.to_str()).unwrap_or("custom");
            out.push(PlayerInfo {
                id: "custom".into(),
                name: format!("Custom ({fname})"),
                path: cp.to_string_lossy().into_owned(),
            });
        }
    }
    out
}

fn launch_player(player_id: &str, url: &str, title: &str, settings: &Settings) -> bool {
    for p in detect_players(settings) {
        if p.id == player_id && !p.path.is_empty() {
            let mut cmd = Command::new(&p.path);
            if player_id == "vlc" {
                cmd.args([
                    "--no-video-title-show",
                    "--network-caching=3000",
                    "--file-caching=3000",
                    &format!("--meta-title={title}"),
                    url,
                ]);
            } else if player_id == "mpv" || player_id == "mpvnet" {
                cmd.args([
                    "--cache=yes",
                    "--demuxer-readahead-secs=30",
                    &format!("--force-media-title={title}"),
                    url,
                ]);
            } else {
                cmd.arg(url);
            }
            return cmd.spawn().is_ok();
        }
    }
    false
}

async fn ensure_rqbit(inner: &mut EngineInner, download_dir: &str) -> Result<(Api, u16), String> {
    if let Some(api) = &inner.rqbit_api {
        return Ok((api.clone(), inner.rqbit_port));
    }
    let out_dir = if download_dir.trim().is_empty() {
        std::env::temp_dir().join("PopcornNativeTauriStream")
    } else {
        PathBuf::from(download_dir.trim())
    };
    let _ = std::fs::create_dir_all(&out_dir);

    let mut opts = SessionOptions::default();
    opts.dht = Some(DhtSessionConfig {
        bootstrap_addrs: None,
        port: None,
        persistence: None,
    });
    opts.persistence = None;
    let session = match Session::new_with_opts(out_dir.clone(), opts).await {
        Ok(s) => s,
        Err(_) => {
            let mut fallback = SessionOptions::default();
            fallback.dht = None;
            fallback.persistence = None;
            Session::new_with_opts(out_dir, fallback)
                .await
                .map_err(|e| format!("Failed to start librqbit session: {e}"))?
        }
    };
    let api = Api::new(session, None, None);
    let http_api = HttpApi::new(
        api.clone(),
        Some(HttpApiOptions {
            allow_create: true,
            ..Default::default()
        }),
    );
    let listener = RqTcpListener::bind_tcp("127.0.0.1:0".parse().unwrap(), Default::default())
        .map_err(|e| format!("Failed to bind librqbit HTTP server: {e}"))?;
    let port = listener.bind_addr().port();
    tokio::spawn(async move {
        let _ = http_api.make_http_api_and_run(listener, None).await;
    });

    inner.rqbit_api = Some(api.clone());
    inner.rqbit_port = port;
    Ok((api, port))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayReq {
    magnet: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    preferred_file: String,
    #[serde(default = "default_player")]
    player: String,
}

async fn h_health() -> impl IntoResponse {
    Json(json!({ "ok": true, "appName": APP_NAME, "engine": "librqbit 9" }))
}

async fn h_get_settings() -> impl IntoResponse {
    Json(load_settings())
}

async fn h_post_settings(Json(s): Json<Settings>) -> impl IntoResponse {
    save_settings(&s);
    Json(load_settings())
}

async fn h_players() -> impl IntoResponse {
    Json(json!({ "players": detect_players(&load_settings()) }))
}

async fn h_get_state() -> impl IntoResponse {
    Json(load_user_state())
}

async fn h_post_state(Json(st): Json<UserState>) -> impl IntoResponse {
    save_user_state(&st);
    Json(st)
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewReq {
    magnet: String,
    #[serde(default)]
    preferred_file: String,
}

fn find_vlc_path(settings: &Settings) -> Option<String> {
    detect_players(settings)
        .into_iter()
        .find(|p| p.id == "vlc" && !p.path.is_empty())
        .map(|p| p.path)
}

fn capture_frames_with_vlc(vlc_path: &str, stream_url: &str, snap_dir: &Path) -> Vec<String> {
    let _ = std::fs::remove_dir_all(snap_dir);
    let _ = std::fs::create_dir_all(snap_dir);
    let snap_dir_str = snap_dir.to_string_lossy().into_owned();

    let mut child = match Command::new(vlc_path)
        .args([
            "-I",
            "dummy",
            "--dummy-quiet",
            "--no-audio",
            "--avcodec-hw=none",
            "--video-filter=scene",
            "--vout=dummy",
            "--scene-format=png",
            "--scene-ratio=30",
            "--scene-width=640",
            "--scene-prefix=q",
            &format!("--scene-path={snap_dir_str}"),
            "--run-time=9",
            "--network-caching=2500",
            stream_url,
            "vlc://quit",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return vec![],
    };

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let mut pngs: Vec<(String, PathBuf, u64)> = std::fs::read_dir(snap_dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".png") {
                let len = e.metadata().ok()?.len();
                Some((name, p, len))
            } else {
                None
            }
        })
        .collect();
    pngs.sort_by(|a, b| a.0.cmp(&b.0));

    // Skip tiny black/intro frames (>12 KB preferred) and pick up to 3 evenly spaced frames
    let non_black: Vec<(String, PathBuf, u64)> = pngs.iter().cloned().filter(|x| x.2 > 12_000).collect();
    let pool = if non_black.len() >= 3 {
        non_black
    } else if !non_black.is_empty() {
        non_black
    } else {
        pngs
    };

    let mut chosen: Vec<&(String, PathBuf, u64)> = Vec::new();
    if pool.len() <= 3 {
        for item in &pool {
            chosen.push(item);
        }
    } else {
        let start = pool.len() / 3;
        let last = pool.len() - 1;
        let mid = (start + last) / 2;
        chosen.push(&pool[start]);
        chosen.push(&pool[mid]);
        chosen.push(&pool[last]);
    }

    let mut frames = Vec::new();
    for (_, path, _) in chosen {
        if let Ok(bytes) = std::fs::read(path) {
            frames.push(format!("data:image/png;base64,{}", base64_encode(&bytes)));
        }
    }
    let _ = std::fs::remove_dir_all(snap_dir);
    frames
}

async fn h_preview(State(state): State<Arc<AppState>>, Json(req): Json<PreviewReq>) -> impl IntoResponse {
    if req.magnet.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "missing magnet").into_response();
    }
    let settings = load_settings();
    let Some(vlc_path) = find_vlc_path(&settings) else {
        return Json(json!({
            "ok": true,
            "frames": [],
            "error": "VLC is required for live frame capture from torrents."
        }))
        .into_response();
    };

    let mut inner = state.engine.lock().await;
    let (api, rq_port) = match ensure_rqbit(&mut inner, &settings.download_dir).await {
        Ok(v) => v,
        Err(e) => {
            return Json(json!({ "ok": false, "frames": [], "error": e })).into_response();
        }
    };

    // Reuse already-active stream URL if previewing the currently playing torrent
    let reuse_url = if inner.active_id.is_some()
        && !inner.active_stream_url.is_empty()
        && inner.active_magnet == req.magnet.trim()
    {
        Some((inner.active_stream_url.clone(), inner.active_title.clone()))
    } else {
        None
    };
    drop(inner);

    let (stream_url, file_name, temp_id) = if let Some((u, t)) = reuse_url {
        (u, t, None)
    } else {
        let listed = match api
            .api_add_torrent(
                AddTorrent::from_url(req.magnet.trim()),
                Some(AddTorrentOptions {
                    overwrite: true,
                    list_only: true,
                    ..Default::default()
                }),
            )
            .await
        {
            Ok(a) => a,
            Err(e) => {
                return Json(json!({
                    "ok": true,
                    "frames": [],
                    "error": format!("Metadata fetch failed: {e}")
                }))
                .into_response();
            }
        };
        let files = listed.details.files.unwrap_or_default();
        let pref = req.preferred_file.replace('\\', "/").to_lowercase();
        let mut chosen_idx = 0usize;
        let mut best_len = 0u64;
        let mut matched = false;
        let mut chosen_name = String::new();
        for (i, f) in files.iter().enumerate() {
            let norm = f.name.replace('\\', "/").to_lowercase();
            if !pref.is_empty() && norm.ends_with(&pref) {
                chosen_idx = i;
                chosen_name = f.name.clone();
                matched = true;
                break;
            }
            if VIDEO_EXTS.iter().any(|e| norm.ends_with(e)) && f.length > best_len {
                chosen_idx = i;
                best_len = f.length;
                chosen_name = f.name.clone();
            }
        }
        if !matched && best_len == 0 {
            for (i, f) in files.iter().enumerate() {
                if f.length > best_len {
                    chosen_idx = i;
                    best_len = f.length;
                    chosen_name = f.name.clone();
                }
            }
        }

        let added = match api
            .api_add_torrent(
                AddTorrent::from_url(req.magnet.trim()),
                Some(AddTorrentOptions {
                    overwrite: true,
                    paused: false,
                    only_files: Some(vec![chosen_idx]),
                    initial_peers: listed.seen_peers,
                    ..Default::default()
                }),
            )
            .await
        {
            Ok(a) => a,
            Err(e) => {
                return Json(json!({
                    "ok": true,
                    "frames": [],
                    "error": format!("Failed to start preview torrent: {e}")
                }))
                .into_response();
            }
        };
        let Some(id) = added.id else {
            return Json(json!({ "ok": true, "frames": [], "error": "Missing torrent id" })).into_response();
        };
        (
            format!("http://127.0.0.1:{rq_port}/torrents/{id}/stream/{chosen_idx}"),
            chosen_name,
            Some(id),
        )
    };

    let snap_dir = std::env::temp_dir().join(format!(
        "PopcornPreview_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    let su = stream_url.clone();
    let frames = tokio::task::spawn_blocking(move || capture_frames_with_vlc(&vlc_path, &su, &snap_dir))
        .await
        .unwrap_or_default();

    if let Some(tid) = temp_id {
        let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(tid)).await;
    }

    Json(json!({
        "ok": true,
        "frames": frames,
        "fileName": file_name,
        "error": if frames.is_empty() { "No frames captured — torrent may have too few seeders or timed out." } else { "" }
    }))
    .into_response()
}

async fn h_stop(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    state.stream_gen.fetch_add(1, Ordering::SeqCst);
    let mut inner = state.engine.lock().await;
    if let (Some(api), Some(id)) = (inner.rqbit_api.clone(), inner.active_id.take()) {
        let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(id)).await;
    }
    inner.active_magnet.clear();
    inner.active_stream_url.clear();
    inner.buffering = false;
    inner.buffer_got = 0;
    inner.buffer_target = 0;
    Json(json!({ "ok": true }))
}

async fn h_stream_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let inner = state.engine.lock().await;
    let (Some(api), Some(id)) = (inner.rqbit_api.clone(), inner.active_id) else {
        return Json(json!({ "active": false, "status": "Idle", "progress": 0, "downloadRate": 0, "peers": 0 }));
    };
    let title = inner.active_title.clone();
    let buffering = inner.buffering;
    let buf_got = inner.buffer_got;
    let buf_target = inner.buffer_target;
    drop(inner);

    match api.api_stats_v1(TorrentIdOrHash::Id(id)) {
        Ok(stats) => {
            let v = serde_json::to_value(stats).unwrap_or(Value::Null);
            let prog = v.get("progress_bytes").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let total = v.get("total_bytes").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let pct = if buffering && buf_target > 0 {
                ((buf_got as f64 / buf_target as f64) * 100.0).clamp(0.0, 100.0)
            } else if total > 0.0 {
                (prog / total) * 100.0
            } else {
                0.0
            };
            let mbps = v
                .pointer("/live/download_speed/mbps")
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0);
            let peers = v
                .pointer("/live/snapshot/peer_stats/live")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let status_txt = if buffering {
                format!(
                    "Pre-buffering sequentially ({:.1} / {:.1} MB)",
                    buf_got as f64 / 1_048_576.0,
                    buf_target as f64 / 1_048_576.0
                )
            } else if pct > 2.0 {
                "Streaming sequentially".to_string()
            } else {
                "Buffering sequentially...".to_string()
            };
            Json(json!({
                "active": true,
                "status": status_txt,
                "progress": pct,
                "downloadRate": (mbps * 1_048_576.0) as u64,
                "peers": peers,
                "title": title
            }))
        }
        Err(_) => Json(json!({ "active": false, "status": "Idle", "progress": 0, "downloadRate": 0, "peers": 0 })),
    }
}

async fn h_play(State(state): State<Arc<AppState>>, Json(req): Json<PlayReq>) -> impl IntoResponse {
    if req.magnet.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "missing magnet").into_response();
    }
    let settings = load_settings();
    let mut inner = state.engine.lock().await;

    if req.player != "internal"
        && inner.active_id.is_some()
        && !inner.active_stream_url.is_empty()
        && inner.active_magnet == req.magnet.trim()
    {
        let stream_url = inner.active_stream_url.clone();
        drop(inner);
        if !launch_player(&req.player, &stream_url, &req.title, &settings) {
            return (
                StatusCode::BAD_REQUEST,
                format!("Player '{}' not found", req.player),
            )
                .into_response();
        }
        return Json(json!({
            "ok": true,
            "streamUrl": stream_url,
            "player": req.player
        }))
        .into_response();
    }

    let my_gen = state.stream_gen.fetch_add(1, Ordering::SeqCst) + 1;
    if let (Some(api), Some(old_id)) = (inner.rqbit_api.clone(), inner.active_id.take()) {
        let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(old_id)).await;
    }
    inner.active_magnet.clear();
    inner.active_stream_url.clear();
    inner.buffering = false;
    inner.buffer_got = 0;
    inner.buffer_target = 0;

    let (api, rq_port) = match ensure_rqbit(&mut inner, &settings.download_dir).await {
        Ok(v) => v,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    drop(inner);

    // Step 1: Resolve metadata with list_only so zero pieces/extra files are downloaded
    let listed = match api
        .api_add_torrent(
            AddTorrent::from_url(req.magnet.trim()),
            Some(AddTorrentOptions {
                overwrite: true,
                list_only: true,
                ..Default::default()
            }),
        )
        .await
    {
        Ok(a) => a,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("metadata failed: {e}")).into_response(),
    };
    if state.stream_gen.load(Ordering::SeqCst) != my_gen {
        return (StatusCode::CONFLICT, "stream cancelled").into_response();
    }

    let files = listed.details.files.unwrap_or_default();
    let pref = req.preferred_file.replace('\\', "/").to_lowercase();
    let mut chosen_idx = 0usize;
    let mut best_len = 0u64;
    let mut matched = false;
    for (i, f) in files.iter().enumerate() {
        let name_norm = f.name.replace('\\', "/").to_lowercase();
        if !pref.is_empty() && name_norm.ends_with(&pref) {
            chosen_idx = i;
            matched = true;
            break;
        }
        if VIDEO_EXTS.iter().any(|e| name_norm.ends_with(e)) && f.length > best_len {
            chosen_idx = i;
            best_len = f.length;
        }
    }
    if !matched && best_len == 0 {
        for (i, f) in files.iter().enumerate() {
            if f.length > best_len {
                chosen_idx = i;
                best_len = f.length;
            }
        }
    }

    // Step 2: Add LIVE immediately filtered to ONLY the target video file
    // (avoids librqbit v9.1.0 paused+unpause bug where state can stay "paused")
    let added = match api
        .api_add_torrent(
            AddTorrent::from_url(req.magnet.trim()),
            Some(AddTorrentOptions {
                overwrite: true,
                paused: false,
                only_files: Some(vec![chosen_idx]),
                initial_peers: listed.seen_peers,
                ..Default::default()
            }),
        )
        .await
    {
        Ok(a) => a,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("add_torrent failed: {e}")).into_response(),
    };

    let Some(id) = added.id else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "torrent id missing").into_response();
    };
    if state.stream_gen.load(Ordering::SeqCst) != my_gen {
        let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(id)).await;
        return (StatusCode::CONFLICT, "stream cancelled").into_response();
    }

    let stream_url = format!("http://127.0.0.1:{rq_port}/torrents/{id}/stream/{chosen_idx}");
    let target = if best_len > 0 { best_len.min(PREBUFFER_TARGET_BYTES) } else { PREBUFFER_TARGET_BYTES };
    {
        let mut inner = state.engine.lock().await;
        if state.stream_gen.load(Ordering::SeqCst) != my_gen {
            drop(inner);
            let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(id)).await;
            return (StatusCode::CONFLICT, "stream cancelled").into_response();
        }
        inner.active_id = Some(id);
        inner.active_file_idx = chosen_idx;
        inner.active_title = req.title.clone();
        inner.active_magnet = req.magnet.trim().to_string();
        inner.active_stream_url = stream_url.clone();
        inner.buffering = true;
        inner.buffer_got = 0;
        inner.buffer_target = target;
    }

    // Sequentially pre-buffer the first ~2 MB from byte 0 so pieces 0, 1, 2... download in order
    if let Ok(mut pre) = api.api_stream(TorrentIdOrHash::Id(id), chosen_idx).await {
        let mut got: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        let deadline = Instant::now() + Duration::from_secs(20);
        while got < target && Instant::now() < deadline {
            if state.stream_gen.load(Ordering::SeqCst) != my_gen {
                drop(pre);
                let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(id)).await;
                return (StatusCode::CONFLICT, "stream cancelled").into_response();
            }
            let remain = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(200));
            match tokio::time::timeout(remain.min(Duration::from_secs(2)), pre.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) => break,
                Ok(Ok(n)) => {
                    got += n as u64;
                    let mut inner = state.engine.lock().await;
                    inner.buffer_got = got;
                }
                Err(_) => {}
            }
        }
        drop(pre);
    }

    {
        let mut inner = state.engine.lock().await;
        if state.stream_gen.load(Ordering::SeqCst) != my_gen {
            return (StatusCode::CONFLICT, "stream cancelled").into_response();
        }
        inner.buffering = false;
    }

    if req.player != "internal" {
        if !launch_player(&req.player, &stream_url, &req.title, &settings) {
            return (
                StatusCode::BAD_REQUEST,
                format!("Player '{}' not found", req.player),
            )
                .into_response();
        }
    }

    Json(json!({
        "ok": true,
        "streamUrl": stream_url,
        "player": req.player
    }))
    .into_response()
}

fn main() {
    // Avoid Windows WPAD proxy auto-detection stalling WebView2 on 127.0.0.1
    if std::env::var_os("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").is_none() {
        unsafe {
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "--no-proxy-server");
        }
    }
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let state = Arc::new(AppState {
        engine: Mutex::new(EngineInner::default()),
        stream_gen: Arc::new(AtomicU64::new(0)),
    });

    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .expect("bind local ui server");
    let ui_port = listener.local_addr().expect("local addr").port();

    let app_router = Router::new()
        .route("/", get(|| async { ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX_HTML) }))
        .route("/styles.css", get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLES_CSS) }))
        .route("/app.js", get(|| async { ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], APP_JS) }))
        .route("/api/health", get(h_health))
        .route("/api/settings", get(h_get_settings).post(h_post_settings))
        .route("/api/players", get(h_players))
        .route("/api/state", get(h_get_state).post(h_post_state))
        .route("/api/play", post(h_play))
        .route("/api/preview", post(h_preview))
        .route("/api/stop", post(h_stop))
        .route("/api/stream-status", get(h_stream_status))
        .with_state(state);

    let _server_guard = rt.enter();
    rt.spawn(async move {
        let _ = axum::serve(listener, app_router).await;
    });

    let target_url = format!("http://127.0.0.1:{ui_port}/");
    tauri::Builder::default()
        .setup(move |app| {
            let url = target_url.parse().unwrap();
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title(APP_NAME)
                .inner_size(1280.0, 780.0)
                .min_inner_size(900.0, 560.0)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error running tauri application");
}
