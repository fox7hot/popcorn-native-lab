#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, ColorImage, CornerRadius, FontId, Frame, Layout,
    Margin, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle,
    TopBottomPanel, Vec2,
};
use librqbit::api::{Api, TorrentIdOrHash};
use librqbit::http_api::{HttpApi, HttpApiOptions};
use librqbit::{AddTorrent, AddTorrentOptions, DhtSessionConfig, Session, SessionOptions};
use librqbit_dualstack_sockets::TcpListener as RqTcpListener;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

// Popcorn Time Official Dark palette (from Official_-_Dark_theme.css)
const PT_BG: Color32 = Color32::from_rgb(23, 24, 27); // #17181b
const PT_HEADER: Color32 = Color32::from_rgb(19, 20, 24); // #131418
const PT_SURFACE: Color32 = Color32::from_rgb(30, 32, 39); // #1e2027
const PT_SURFACE_HOVER: Color32 = Color32::from_rgb(11, 19, 31); // #0b131f
const PT_INPUT: Color32 = Color32::from_rgb(15, 16, 20); // #0f1014
const PT_BORDER: Color32 = Color32::from_rgb(44, 48, 58);
const PT_BLUE: Color32 = Color32::from_rgb(45, 114, 217); // #2d72d9
const PT_BLUE_HOVER: Color32 = Color32::from_rgb(64, 132, 232);
const PT_TEXT: Color32 = Color32::from_rgb(245, 246, 248);
const PT_MUTED: Color32 = Color32::from_rgb(163, 165, 167); // #a3a5a7
const PT_SUBTEXT: Color32 = Color32::from_rgb(195, 197, 199); // #c3c5c7
const PT_GREEN: Color32 = Color32::from_rgb(92, 184, 92); // #5cb85c
const PT_RED: Color32 = Color32::from_rgb(217, 83, 79);
const PT_GOLD: Color32 = Color32::from_rgb(251, 191, 36);

const TMDB_BASE: &str = "https://api.themoviedb.org/3";
const TMDB_IMG_POSTER: &str = "https://image.tmdb.org/t/p/w342";
const TMDB_IMG_BACKDROP: &str = "https://image.tmdb.org/t/p/w780";
const CINEMETA_BASE: &str = "https://v3-cinemeta.strem.io";
const PREBUFFER_TARGET_BYTES: u64 = 2 * 1024 * 1024; // 2 MB sequential head buffer
const VIDEO_EXTS: &[&str] = &[".mkv", ".mp4", ".m4v", ".avi", ".mov", ".wmv", ".webm"];
const DEFAULT_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://tracker.openbittorrent.com:6969/announce",
    "wss://tracker.openwebtorrent.com",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Movies,
    Series,
    Anime,
    Torrents,
    Bookmarks,
    Watched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortKind {
    Trending,
    Popularity,
    Latest,
    Rating,
}

impl SortKind {
    fn label(self) -> &'static str {
        match self {
            SortKind::Trending => "Trending",
            SortKind::Popularity => "Popularity",
            SortKind::Latest => "Latest",
            SortKind::Rating => "Top Rated",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MediaItem {
    kind: String, // "movie" or "show"
    is_anime: bool,
    tmdb_id: u64,
    imdb_id: String,
    title: String,
    year: String,
    rating: f32,
    poster: String,
    #[serde(default)]
    backdrop: String,
    overview: String,
}

impl MediaItem {
    fn key(&self) -> String {
        if !self.imdb_id.is_empty() {
            format!("{}:{}", self.kind, self.imdb_id)
        } else {
            format!("{}:tmdb:{}", self.kind, self.tmdb_id)
        }
    }
}

#[derive(Debug, Clone)]
struct EpisodeItem {
    season: i32,
    episode: i32,
    title: String,
    released: String,
}

#[derive(Debug, Clone)]
struct StreamEntry {
    title: String,
    provider: String,
    quality: String,
    seeds: u32,
    size: String,
    file: String,
    magnet: String,
    score: i32,
}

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
    "vlc".to_string()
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
    bookmarks: Vec<MediaItem>,
    #[serde(default)]
    watched: Vec<MediaItem>,
}

#[derive(Debug, Clone)]
struct PlayerInfo {
    id: String,
    name: String,
    path: String,
}

#[derive(Debug, Clone, Default)]
struct ActiveStream {
    active: bool,
    buffering: bool,
    title: String,
    status: String,
    progress: f32,
    buffer_pct: f32,
    speed_bps: u64,
    peers: u64,
    stream_url: String,
}

enum AppEvent {
    CatalogLoaded { items: Vec<MediaItem>, err: Option<String> },
    ImageLoaded { url: String, img: ColorImage },
    DetailReady {
        item_key: String,
        imdb_id: String,
        episodes: Vec<EpisodeItem>,
        streams: Vec<StreamEntry>,
        err: Option<String>,
    },
    EpisodeStreams { streams: Vec<StreamEntry> },
    TorrentResults { entries: Vec<StreamEntry>, err: Option<String> },
    StreamAttached { stream_id: u64, torrent_id: usize, url: String },
    StreamBufferProgress { stream_id: u64, got: u64, target: u64 },
    StreamReady { stream_id: u64, url: String, title: String, torrent_id: usize },
    StreamError { stream_id: u64, err: String },
    StreamStats { progress: f32, speed_bps: u64, peers: u64 },
}

fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    let dir = PathBuf::from(base).join("PopcornNative").join("rust-egui");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn autodetect_tmdb_key() -> String {
    if let Ok(k) = std::env::var("TMDB_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("Popcorn-Time").join("src").join("app").join("settings.js");
        if let Ok(txt) = std::fs::read_to_string(p) {
            if let Some(pos) = txt.find("tmdb") {
                let tail = &txt[pos..];
                if let Some(ak) = tail.find("api_key") {
                    let after = &tail[ak + 7..];
                    for quote in ['\'', '"'] {
                        if let Some(s) = after.find(quote) {
                            let rest = &after[s + 1..];
                            if let Some(e) = rest.find(quote) {
                                let cand = &rest[..e];
                                if cand.len() >= 16 && cand.chars().all(|c| c.is_ascii_hexdigit()) {
                                    return cand.to_string();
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
    let mut s = std::fs::read_to_string(data_dir().join("settings.json"))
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
    if let Ok(j) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(data_dir().join("settings.json"), j);
    }
}

fn load_user_state() -> UserState {
    std::fs::read_to_string(data_dir().join("state.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<UserState>(&t).ok())
        .unwrap_or_default()
}

fn save_user_state(st: &UserState) {
    if let Ok(j) = serde_json::to_string_pretty(st) {
        let _ = std::fs::write(data_dir().join("state.json"), j);
    }
}

fn detect_players(settings: &Settings) -> Vec<PlayerInfo> {
    let mut out = Vec::new();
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
    out.push(PlayerInfo {
        id: "browser".into(),
        name: "Default System Handler".into(),
        path: String::new(),
    });
    out
}

fn launch_player(player_id: &str, url: &str, title: &str, settings: &Settings) {
    if player_id == "browser" {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
        return;
    }
    let players = detect_players(settings);
    let chosen = players
        .iter()
        .find(|p| p.id == player_id && !p.path.is_empty())
        .or_else(|| players.iter().find(|p| !p.path.is_empty()));
    if let Some(p) = chosen {
        let mut cmd = Command::new(&p.path);
        if p.id == "vlc" {
            cmd.args([
                "--no-video-title-show",
                "--network-caching=3000",
                "--file-caching=3000",
                &format!("--meta-title={title}"),
                url,
            ]);
        } else if p.id == "mpv" || p.id == "mpvnet" {
            cmd.args([
                "--cache=yes",
                "--demuxer-readahead-secs=30",
                &format!("--force-media-title={title}"),
                url,
            ]);
        } else {
            cmd.arg(url);
        }
        let _ = cmd.spawn();
    } else {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".into();
    }
    let b = bytes as f64;
    if b >= 1_073_741_824.0 {
        format!("{:.2} GB", b / 1_073_741_824.0)
    } else if b >= 1_048_576.0 {
        format!("{:.1} MB", b / 1_048_576.0)
    } else {
        format!("{} KB", bytes / 1024)
    }
}

fn uv_cover(img_size: Vec2, target_size: Vec2) -> Rect {
    if img_size.x <= 0.0 || img_size.y <= 0.0 || target_size.x <= 0.0 || target_size.y <= 0.0 {
        return Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    }
    let img_ar = img_size.x / img_size.y;
    let tgt_ar = target_size.x / target_size.y;
    if img_ar > tgt_ar {
        let w = tgt_ar / img_ar;
        let x0 = (1.0 - w) * 0.5;
        Rect::from_min_max(Pos2::new(x0, 0.0), Pos2::new(x0 + w, 1.0))
    } else {
        let h = img_ar / tgt_ar;
        let y0 = (1.0 - h) * 0.5;
        Rect::from_min_max(Pos2::new(0.0, y0), Pos2::new(1.0, y0 + h))
    }
}

fn paint_vertical_gradient(painter: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    let idx = mesh.vertices.len() as u32;
    mesh.vertices.push(egui::epaint::Vertex { pos: rect.left_top(), uv: egui::epaint::WHITE_UV, color: top });
    mesh.vertices.push(egui::epaint::Vertex { pos: rect.right_top(), uv: egui::epaint::WHITE_UV, color: top });
    mesh.vertices.push(egui::epaint::Vertex { pos: rect.right_bottom(), uv: egui::epaint::WHITE_UV, color: bottom });
    mesh.vertices.push(egui::epaint::Vertex { pos: rect.left_bottom(), uv: egui::epaint::WHITE_UV, color: bottom });
    mesh.indices.extend_from_slice(&[idx, idx + 1, idx + 2, idx, idx + 2, idx + 3]);
    painter.add(egui::Shape::mesh(mesh));
}

fn build_magnet(hash: &str, name: &str, sources: &[String]) -> String {
    let mut trs: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |t: &str| {
        let clean = t.strip_prefix("tracker:").unwrap_or(t).trim();
        if (clean.starts_with("udp://")
            || clean.starts_with("http://")
            || clean.starts_with("https://")
            || clean.starts_with("wss://"))
            && trs.len() < 16
            && seen.insert(clean.to_string())
        {
            trs.push(clean.to_string());
        }
    };
    for s in sources {
        if s.starts_with("tracker:") {
            push(s);
        }
    }
    for t in DEFAULT_TRACKERS {
        push(t);
    }
    let mut m = format!(
        "magnet:?xt=urn:btih:{}&dn={}",
        urlencoding::encode(hash),
        urlencoding::encode(name)
    );
    for t in trs {
        m.push_str("&tr=");
        m.push_str(&urlencoding::encode(&t));
    }
    m
}

fn detect_quality(name: &str, title: &str) -> String {
    let c = format!("{name} {title}").to_lowercase();
    if c.contains("2160p") || c.contains("2155p") || c.contains("4k") || c.contains("uhd") || c.contains("4320p") {
        "2160p".into()
    } else if c.contains("1080p") || c.contains("1080i") || c.contains("fhd") {
        "1080p".into()
    } else if c.contains("720p") {
        "720p".into()
    } else {
        "480p".into()
    }
}

fn extract_after_emoji(text: &str, emoji: &str) -> String {
    if let Some(pos) = text.find(emoji) {
        let rest = &text[pos + emoji.len()..];
        let trimmed = rest.trim_start();
        let end = trimmed
            .find(|c: char| c == '\n' || c == '💾' || c == '⚙' || c == '👤')
            .unwrap_or(trimmed.len());
        return trimmed[..end].trim().to_string();
    }
    String::new()
}

fn parse_torrentio_value(v: &Value, is_anime: bool) -> Vec<StreamEntry> {
    let mut out = Vec::new();
    let Some(streams) = v.get("streams").and_then(|s| s.as_array()) else {
        return out;
    };
    for s in streams {
        let Some(hash) = s.get("infoHash").and_then(|x| x.as_str()) else {
            continue;
        };
        let name_str = s.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let title_str = s.get("title").and_then(|x| x.as_str()).unwrap_or("");
        let filename = s
            .pointer("/behaviorHints/filename")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let low_all = format!("{title_str} {filename}").to_lowercase();
        if low_all.contains("readme/readme.mkv") || low_all.contains(".exe") || low_all.contains(".lnk") || low_all.contains(".zip") {
            continue;
        }
        let display_title = title_str
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or(if !filename.is_empty() { filename } else { hash })
            .to_string();
        let seeds: u32 = extract_after_emoji(title_str, "👤")
            .split_whitespace()
            .next()
            .and_then(|x| x.parse().ok())
            .unwrap_or(0);
        let size = extract_after_emoji(title_str, "💾");
        let provider = {
            let p = extract_after_emoji(title_str, "⚙️");
            if p.is_empty() { "Torrentio".to_string() } else { p }
        };
        let quality = detect_quality(name_str, &format!("{display_title} {filename}"));

        let has_en = title_str.contains("🇬🇧")
            || title_str.contains("🇺🇸")
            || low_all.contains("english")
            || low_all.contains("multi audio")
            || low_all.contains("dual audio")
            || low_all.contains("multi");
        let has_anime_en = is_anime
            && (low_all.contains("multi sub")
                || low_all.contains("subsplease")
                || low_all.contains("erai-raws")
                || low_all.contains("nyaasi"));
        let has_cyrillic = title_str.chars().filter(|c| ('\u{0400}'..='\u{04FF}').contains(c)).count() >= 4;
        let has_ru = title_str.contains("🇷🇺")
            || title_str.contains("🇺🇦")
            || low_all.contains("rutor")
            || low_all.contains("rutracker")
            || low_all.contains("hurtom")
            || has_cyrillic;
        let ru_only = has_ru && !has_en && !has_anime_en;
        let is_cam = low_all.contains("hdcam")
            || low_all.contains("camrip")
            || low_all.contains("telesync")
            || low_all.contains("hdts");

        let mut score = seeds.min(2000) as i32;
        if ru_only {
            score -= 100_000;
        } else if has_en || has_anime_en {
            score += 5_000;
        }
        if is_cam {
            score -= 20_000;
        }
        if is_anime && (low_all.contains("subsplease") || low_all.contains("erai-raws")) {
            score += 1_500;
        }

        let sources: Vec<String> = s
            .get("sources")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|i| i.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let file = if VIDEO_EXTS.iter().any(|e| filename.to_lowercase().ends_with(e)) {
            filename.to_string()
        } else {
            String::new()
        };
        let magnet = build_magnet(hash, if !filename.is_empty() { filename } else { &display_title }, &sources);
        out.push(StreamEntry {
            title: display_title,
            provider,
            quality,
            seeds,
            size,
            file,
            magnet,
            score,
        });
    }
    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| b.seeds.cmp(&a.seeds)));
    let mut seen = HashSet::new();
    out.retain(|x| seen.insert(x.magnet.split('&').next().unwrap_or("").to_lowercase()));
    out.truncate(40);
    out
}

fn parse_today_ymd() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    civil_from_days(secs / 86_400)
}

fn date_offset_ymd(offset_days: i64) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    civil_from_days((secs / 86_400) + offset_days)
}

fn civil_from_days(z: i64) -> String {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn apply_popcorn_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = PT_BG;
    visuals.window_fill = Color32::from_rgb(28, 30, 36);
    visuals.extreme_bg_color = PT_INPUT;
    visuals.faint_bg_color = PT_SURFACE;
    visuals.override_text_color = Some(PT_TEXT);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(6);
    visuals.window_stroke = Stroke::new(1.0, PT_BORDER);
    visuals.selection.bg_fill = PT_BLUE;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    visuals.widgets.noninteractive.bg_fill = PT_SURFACE;
    visuals.widgets.noninteractive.weak_bg_fill = PT_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, PT_BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, PT_SUBTEXT);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 38, 46);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(35, 38, 46);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, PT_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, PT_SUBTEXT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = PT_SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = PT_SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, PT_BLUE);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = PT_BLUE;
    visuals.widgets.active.weak_bg_fill = PT_BLUE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, PT_BLUE_HOVER);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    style.spacing.window_margin = Margin::same(18);
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.floating = true;
    ctx.set_style(style);
}

struct PopcornEguiApp {
    rt: Arc<tokio::runtime::Runtime>,
    http: reqwest::Client,
    tx: Sender<AppEvent>,
    rx: Receiver<AppEvent>,
    rqbit_api: Arc<tokio::sync::Mutex<Option<(Api, u16)>>>,
    stream_gen: Arc<AtomicU64>,
    active_torrent_id: Option<usize>,

    settings: Settings,
    user_state: UserState,
    players: Vec<PlayerInfo>,

    tab: Tab,
    sort: SortKind,
    catalog_query: String,
    torrent_query: String,
    torrent_category: String,
    status_msg: String,

    items: Vec<MediaItem>,
    images: HashMap<String, TextureHandle>,
    image_requested: HashSet<String>,

    selected_item: Option<MediaItem>,
    detail_episodes: Vec<EpisodeItem>,
    detail_selected_season: i32,
    detail_selected_ep: Option<(i32, i32)>,
    detail_streams: Vec<StreamEntry>,
    detail_selected_stream: usize,
    detail_show_more: bool,
    detail_loading: bool,

    torrent_results: Vec<StreamEntry>,
    torrent_loading: bool,

    show_settings: bool,
    active_stream: ActiveStream,
    last_poll: Instant,
}

impl PopcornEguiApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_popcorn_theme(&cc.egui_ctx);

        let rt = Arc::new(tokio::runtime::Runtime::new().expect("tokio runtime"));
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .expect("reqwest client");
        let (tx, rx) = channel();
        let settings = load_settings();
        let user_state = load_user_state();
        let players = detect_players(&settings);

        let mut app = Self {
            rt,
            http,
            tx,
            rx,
            rqbit_api: Arc::new(tokio::sync::Mutex::new(None)),
            stream_gen: Arc::new(AtomicU64::new(0)),
            active_torrent_id: None,
            settings,
            user_state,
            players,
            tab: Tab::Movies,
            sort: SortKind::Trending,
            catalog_query: String::new(),
            torrent_query: String::new(),
            torrent_category: "All".into(),
            status_msg: String::new(),
            items: Vec::new(),
            images: HashMap::new(),
            image_requested: HashSet::new(),
            selected_item: None,
            detail_episodes: Vec::new(),
            detail_selected_season: 1,
            detail_selected_ep: None,
            detail_streams: Vec::new(),
            detail_selected_stream: 0,
            detail_show_more: false,
            detail_loading: false,
            torrent_results: Vec::new(),
            torrent_loading: false,
            show_settings: false,
            active_stream: ActiveStream::default(),
            last_poll: Instant::now(),
        };
        app.fetch_catalog(cc.egui_ctx.clone());
        app
    }

    fn is_bookmarked(&self, item: &MediaItem) -> bool {
        let k = item.key();
        self.user_state.bookmarks.iter().any(|x| x.key() == k)
    }

    fn is_watched(&self, item: &MediaItem) -> bool {
        let k = item.key();
        self.user_state.watched.iter().any(|x| x.key() == k)
    }

    fn fetch_catalog(&mut self, ctx: egui::Context) {
        if self.tab == Tab::Bookmarks {
            self.items = self.user_state.bookmarks.clone();
            self.status_msg.clear();
            return;
        }
        if self.tab == Tab::Watched {
            self.items = self.user_state.watched.clone();
            self.status_msg.clear();
            return;
        }
        if self.tab == Tab::Torrents {
            self.status_msg.clear();
            return;
        }
        if self.settings.tmdb_key.trim().is_empty() {
            self.status_msg = "No TMDB API key found — click Settings (⚙) to add a free TMDB v3 API key.".into();
            self.items.clear();
            return;
        }

        let key = urlencoding::encode(self.settings.tmdb_key.trim()).into_owned();
        let today = parse_today_ymd();
        let tab = self.tab;
        let sort = self.sort;
        let q = self.catalog_query.trim().to_string();

        let url = match tab {
            Tab::Movies => {
                if !q.is_empty() {
                    format!("{TMDB_BASE}/search/movie?api_key={key}&include_adult=false&query={}", urlencoding::encode(&q))
                } else {
                    match sort {
                        SortKind::Trending => format!("{TMDB_BASE}/trending/movie/week?api_key={key}"),
                        SortKind::Latest => format!("{TMDB_BASE}/discover/movie?api_key={key}&include_adult=false&sort_by=primary_release_date.desc&primary_release_date.lte={today}&vote_count.gte=2"),
                        SortKind::Rating => format!("{TMDB_BASE}/discover/movie?api_key={key}&include_adult=false&sort_by=vote_average.desc&vote_count.gte=200"),
                        SortKind::Popularity => format!("{TMDB_BASE}/discover/movie?api_key={key}&include_adult=false&sort_by=popularity.desc&vote_count.gte=10"),
                    }
                }
            }
            Tab::Series => {
                if !q.is_empty() {
                    format!("{TMDB_BASE}/search/tv?api_key={key}&include_adult=false&query={}", urlencoding::encode(&q))
                } else {
                    match sort {
                        SortKind::Trending => format!("{TMDB_BASE}/trending/tv/week?api_key={key}"),
                        SortKind::Latest => format!("{TMDB_BASE}/discover/tv?api_key={key}&include_adult=false&sort_by=popularity.desc&air_date.gte={}&air_date.lte={today}", date_offset_ymd(-30)),
                        SortKind::Rating => format!("{TMDB_BASE}/discover/tv?api_key={key}&include_adult=false&sort_by=vote_average.desc&vote_count.gte=200"),
                        SortKind::Popularity => format!("{TMDB_BASE}/discover/tv?api_key={key}&include_adult=false&sort_by=popularity.desc&vote_count.gte=10"),
                    }
                }
            }
            Tab::Anime => {
                if !q.is_empty() {
                    format!("{TMDB_BASE}/search/tv?api_key={key}&include_adult=false&query={}", urlencoding::encode(&q))
                } else {
                    match sort {
                        SortKind::Trending => format!("{TMDB_BASE}/discover/tv?api_key={key}&with_genres=16&with_original_language=ja&sort_by=popularity.desc&air_date.gte={}&air_date.lte={today}", date_offset_ymd(-180)),
                        SortKind::Latest => format!("{TMDB_BASE}/discover/tv?api_key={key}&with_genres=16&with_original_language=ja&sort_by=popularity.desc&air_date.gte={}&air_date.lte={today}", date_offset_ymd(-45)),
                        SortKind::Rating => format!("{TMDB_BASE}/discover/tv?api_key={key}&with_genres=16&with_original_language=ja&sort_by=vote_average.desc&vote_count.gte=200"),
                        SortKind::Popularity => format!("{TMDB_BASE}/discover/tv?api_key={key}&with_genres=16&with_original_language=ja&sort_by=popularity.desc&vote_count.gte=40"),
                    }
                }
            }
            _ => return,
        };

        self.status_msg = "Loading catalog...".into();
        let http = self.http.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match http.get(&url).send().await {
                Ok(resp) => match resp.json::<Value>().await {
                    Ok(v) => {
                        let mut out = Vec::new();
                        if let Some(arr) = v.get("results").and_then(|r| r.as_array()) {
                            for m in arr {
                                let is_ja_anim = m
                                    .get("genre_ids")
                                    .and_then(|g| g.as_array())
                                    .map(|g| g.iter().any(|x| x.as_u64() == Some(16)))
                                    .unwrap_or(false)
                                    && m.get("original_language").and_then(|l| l.as_str()) == Some("ja");
                                if tab == Tab::Anime && !q.is_empty() && !is_ja_anim {
                                    continue;
                                }
                                let kind = if tab == Tab::Movies { "movie" } else { "show" };
                                let poster = m
                                    .get("poster_path")
                                    .and_then(|p| p.as_str())
                                    .map(|p| format!("{TMDB_IMG_POSTER}{p}"))
                                    .unwrap_or_default();
                                let backdrop = m
                                    .get("backdrop_path")
                                    .and_then(|p| p.as_str())
                                    .map(|p| format!("{TMDB_IMG_BACKDROP}{p}"))
                                    .unwrap_or_default();
                                let year = m
                                    .get("release_date")
                                    .or_else(|| m.get("first_air_date"))
                                    .and_then(|d| d.as_str())
                                    .unwrap_or("")
                                    .chars()
                                    .take(4)
                                    .collect();
                                out.push(MediaItem {
                                    kind: kind.into(),
                                    is_anime: tab == Tab::Anime,
                                    tmdb_id: m.get("id").and_then(|x| x.as_u64()).unwrap_or(0),
                                    imdb_id: String::new(),
                                    title: m
                                        .get("title")
                                        .or_else(|| m.get("name"))
                                        .and_then(|t| t.as_str())
                                        .unwrap_or("Untitled")
                                        .to_string(),
                                    year,
                                    rating: m.get("vote_average").and_then(|r| r.as_f64()).unwrap_or(0.0) as f32,
                                    poster,
                                    backdrop,
                                    overview: m.get("overview").and_then(|o| o.as_str()).unwrap_or("").to_string(),
                                });
                            }
                        }
                        let _ = tx.send(AppEvent::CatalogLoaded { items: out, err: None });
                    }
                    Err(e) => {
                        let _ = tx.send(AppEvent::CatalogLoaded { items: vec![], err: Some(e.to_string()) });
                    }
                },
                Err(e) => {
                    let _ = tx.send(AppEvent::CatalogLoaded { items: vec![], err: Some(e.to_string()) });
                }
            }
            ctx.request_repaint();
        });
    }

    fn request_image(&mut self, url: &str, ctx: egui::Context) {
        if url.is_empty() || self.images.contains_key(url) || self.image_requested.contains(url) {
            return;
        }
        self.image_requested.insert(url.to_string());
        let u = url.to_string();
        let http = self.http.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            if let Ok(resp) = http.get(&u).send().await {
                if let Ok(bytes) = resp.bytes().await {
                    if let Ok(decoded) = image::load_from_memory(&bytes) {
                        let rgba = decoded.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let img = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                        let _ = tx.send(AppEvent::ImageLoaded { url: u, img });
                        ctx.request_repaint();
                    }
                }
            }
        });
    }

    fn open_detail(&mut self, item: MediaItem, ctx: egui::Context) {
        if !item.backdrop.is_empty() {
            self.request_image(&item.backdrop, ctx.clone());
        }
        if !item.poster.is_empty() {
            self.request_image(&item.poster, ctx.clone());
        }
        let key = item.key();
        let tmdb_key = self.settings.tmdb_key.clone();
        let tor_base = {
            let b = self.settings.torrentio_base.trim().to_string();
            if b.ends_with('/') { b } else { format!("{b}/") }
        };
        self.selected_item = Some(item.clone());
        self.detail_episodes.clear();
        self.detail_streams.clear();
        self.detail_selected_stream = 0;
        self.detail_show_more = false;
        self.detail_selected_ep = None;
        self.detail_loading = true;

        let http = self.http.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let mut imdb = item.imdb_id.clone();
            if imdb.is_empty() && item.tmdb_id > 0 && !tmdb_key.is_empty() {
                let kind_seg = if item.kind == "movie" { "movie" } else { "tv" };
                let u = format!(
                    "{TMDB_BASE}/{kind_seg}/{}/external_ids?api_key={}",
                    item.tmdb_id,
                    urlencoding::encode(&tmdb_key)
                );
                if let Ok(r) = http.get(&u).send().await {
                    if let Ok(v) = r.json::<Value>().await {
                        imdb = v.get("imdb_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    }
                }
            }
            if imdb.is_empty() {
                let _ = tx.send(AppEvent::DetailReady {
                    item_key: key,
                    imdb_id: String::new(),
                    episodes: vec![],
                    streams: vec![],
                    err: Some("IMDb ID not found".into()),
                });
                ctx.request_repaint();
                return;
            }
            if item.kind == "movie" {
                let mut streams = Vec::new();
                if let Ok(r) = http.get(format!("{tor_base}stream/movie/{imdb}.json")).send().await {
                    if let Ok(v) = r.json::<Value>().await {
                        streams = parse_torrentio_value(&v, false);
                    }
                }
                let _ = tx.send(AppEvent::DetailReady { item_key: key, imdb_id: imdb, episodes: vec![], streams, err: None });
            } else {
                let mut eps = Vec::new();
                if let Ok(r) = http.get(format!("{CINEMETA_BASE}/meta/series/{imdb}.json")).send().await {
                    if let Ok(v) = r.json::<Value>().await {
                        if let Some(videos) = v.pointer("/meta/videos").and_then(|x| x.as_array()) {
                            for vid in videos {
                                let season = vid.get("season").and_then(|x| x.as_i64()).unwrap_or(-1) as i32;
                                let episode = vid.get("episode").and_then(|x| x.as_i64()).unwrap_or(-1) as i32;
                                if season <= 0 || episode <= 0 {
                                    continue;
                                }
                                eps.push(EpisodeItem {
                                    season,
                                    episode,
                                    title: vid
                                        .get("name")
                                        .or_else(|| vid.get("title"))
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("Episode")
                                        .to_string(),
                                    released: vid
                                        .get("released")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("")
                                        .chars()
                                        .take(10)
                                        .collect(),
                                });
                            }
                        }
                    }
                }
                eps.sort_by_key(|e| (e.season, e.episode));
                let _ = tx.send(AppEvent::DetailReady { item_key: key, imdb_id: imdb, episodes: eps, streams: vec![], err: None });
            }
            ctx.request_repaint();
        });
    }

    fn fetch_episode_streams(&mut self, imdb: String, season: i32, episode: i32, is_anime: bool, ctx: egui::Context) {
        self.detail_selected_ep = Some((season, episode));
        self.detail_streams.clear();
        self.detail_selected_stream = 0;
        self.detail_loading = true;
        let tor_base = {
            let b = self.settings.torrentio_base.trim().to_string();
            if b.ends_with('/') { b } else { format!("{b}/") }
        };
        let http = self.http.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let mut streams = Vec::new();
            if let Ok(r) = http.get(format!("{tor_base}stream/series/{imdb}:{season}:{episode}.json")).send().await {
                if let Ok(v) = r.json::<Value>().await {
                    streams = parse_torrentio_value(&v, is_anime);
                }
            }
            let _ = tx.send(AppEvent::EpisodeStreams { streams });
            ctx.request_repaint();
        });
    }

    fn run_torrent_search(&mut self, ctx: egui::Context) {
        let q = self.torrent_query.trim().to_string();
        if q.is_empty() {
            return;
        }
        if q.starts_with("magnet:?") {
            self.start_playback(q, "Magnet Stream".into(), String::new(), ctx);
            return;
        }
        self.selected_item = None;
        self.tab = Tab::Torrents;
        self.torrent_loading = true;
        self.torrent_results.clear();
        let cat = self.torrent_category.clone();
        let http = self.http.clone();
        let tx = self.tx.clone();

        self.rt.spawn(async move {
            let mut all = Vec::new();
            let tp_cat = if cat == "All" { "0" } else { "200" };
            let url = format!("https://apibay.org/q.php?q={}&cat={tp_cat}", urlencoding::encode(&q));
            if let Ok(r) = http.get(&url).send().await {
                if let Ok(Value::Array(rows)) = r.json::<Value>().await {
                    for row in rows.into_iter().take(50) {
                        let id = row.get("id").and_then(|x| x.as_str()).unwrap_or("0");
                        let hash = row.get("info_hash").and_then(|x| x.as_str()).unwrap_or("");
                        if id == "0" || hash.is_empty() || hash.starts_with("0000000000") {
                            continue;
                        }
                        let name = row.get("name").and_then(|x| x.as_str()).unwrap_or("Torrent").to_string();
                        let seeds: u32 = row.get("seeders").and_then(|x| x.as_str()).and_then(|x| x.parse().ok()).unwrap_or(0);
                        let bytes: u64 = row.get("size").and_then(|x| x.as_str()).and_then(|x| x.parse().ok()).unwrap_or(0);
                        all.push(StreamEntry {
                            title: name.clone(),
                            provider: "TPB API".into(),
                            quality: detect_quality("", &name),
                            seeds,
                            size: format_bytes(bytes),
                            file: String::new(),
                            magnet: build_magnet(hash, &name, &[]),
                            score: seeds as i32,
                        });
                    }
                }
            }
            if cat == "All" || cat == "Movies" {
                let yu = format!("https://yts.pw/api/v2/list_movies.json?query_term={}&limit=10", urlencoding::encode(&q));
                if let Ok(r) = http.get(&yu).send().await {
                    if let Ok(v) = r.json::<Value>().await {
                        if let Some(movies) = v.pointer("/data/movies").and_then(|x| x.as_array()) {
                            for m in movies {
                                let title = m.get("title_english").and_then(|x| x.as_str()).unwrap_or("");
                                let yr = m.get("year").and_then(|x| x.as_u64()).unwrap_or(0);
                                if let Some(tors) = m.get("torrents").and_then(|x| x.as_array()) {
                                    for t in tors {
                                        let h = t.get("hash").and_then(|x| x.as_str()).unwrap_or("");
                                        let qual = t.get("quality").and_then(|x| x.as_str()).unwrap_or("720p");
                                        let sz = t.get("size").and_then(|x| x.as_str()).unwrap_or("");
                                        let sd = t.get("seeds").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                                        if !h.is_empty() {
                                            let full = format!("{title} ({yr}) [{qual}]");
                                            all.push(StreamEntry {
                                                title: full.clone(),
                                                provider: "yts.pw".into(),
                                                quality: qual.into(),
                                                seeds: sd,
                                                size: sz.into(),
                                                file: String::new(),
                                                magnet: build_magnet(h, &full, &[]),
                                                score: sd as i32,
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            all.sort_by(|a, b| b.seeds.cmp(&a.seeds));
            let _ = tx.send(AppEvent::TorrentResults { entries: all, err: None });
            ctx.request_repaint();
        });
    }

    fn start_playback(&mut self, magnet: String, title: String, preferred_file: String, ctx: egui::Context) {
        self.stop_playback();
        let my_gen = self.stream_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.active_stream = ActiveStream {
            active: true,
            buffering: true,
            title: title.clone(),
            status: "Connecting to peers & fetching metadata...".into(),
            progress: 0.0,
            buffer_pct: 0.0,
            speed_bps: 0,
            peers: 0,
            stream_url: String::new(),
        };
        let rq_holder = self.rqbit_api.clone();
        let stream_gen = self.stream_gen.clone();
        let dl_dir = self.settings.download_dir.clone();
        let tx = self.tx.clone();

        self.rt.spawn(async move {
            let mut guard = rq_holder.lock().await;
            if guard.is_none() {
                let out_dir = if dl_dir.trim().is_empty() {
                    std::env::temp_dir().join("PopcornNativeEguiStream")
                } else {
                    PathBuf::from(dl_dir.trim())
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
                        match Session::new_with_opts(out_dir, fallback).await {
                            Ok(s) => s,
                            Err(e) => {
                                let _ = tx.send(AppEvent::StreamError { stream_id: my_gen, err: e.to_string() });
                                ctx.request_repaint();
                                return;
                            }
                        }
                    }
                };
                let api = Api::new(session, None, None);
                let http_api = HttpApi::new(api.clone(), Some(HttpApiOptions { allow_create: true, ..Default::default() }));
                let listener = match RqTcpListener::bind_tcp("127.0.0.1:0".parse().unwrap(), Default::default()) {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = tx.send(AppEvent::StreamError { stream_id: my_gen, err: e.to_string() });
                        ctx.request_repaint();
                        return;
                    }
                };
                let port = listener.bind_addr().port();
                tokio::spawn(async move { let _ = http_api.make_http_api_and_run(listener, None).await; });
                *guard = Some((api, port));
            }
            let (api, port) = guard.as_ref().unwrap().clone();
            drop(guard);

            if stream_gen.load(Ordering::SeqCst) != my_gen {
                return;
            }

            // Step 1: Resolve metadata with list_only so zero extra files/pieces download
            let listed = match api
                .api_add_torrent(
                    AddTorrent::from_url(&magnet),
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
                    let _ = tx.send(AppEvent::StreamError { stream_id: my_gen, err: e.to_string() });
                    ctx.request_repaint();
                    return;
                }
            };

            if stream_gen.load(Ordering::SeqCst) != my_gen {
                return;
            }

            // Pick ONLY the single target video file
            let files = listed.details.files.unwrap_or_default();
            let pref = preferred_file.replace('\\', "/").to_lowercase();
            let mut chosen = 0usize;
            let mut best_len = 0u64;
            let mut matched = false;
            for (i, f) in files.iter().enumerate() {
                let norm = f.name.replace('\\', "/").to_lowercase();
                if !pref.is_empty() && norm.ends_with(&pref) {
                    chosen = i;
                    matched = true;
                    break;
                }
                if VIDEO_EXTS.iter().any(|e| norm.ends_with(e)) && f.length > best_len {
                    chosen = i;
                    best_len = f.length;
                }
            }
            if !matched && best_len == 0 {
                for (i, f) in files.iter().enumerate() {
                    if f.length > best_len {
                        chosen = i;
                        best_len = f.length;
                    }
                }
            }

            // Step 2: Add LIVE filtered to ONLY the target video file
            // (avoids librqbit v9.1.0 paused+unpause bug where state stays "paused")
            let added = match api
                .api_add_torrent(
                    AddTorrent::from_url(&magnet),
                    Some(AddTorrentOptions {
                        overwrite: true,
                        paused: false,
                        only_files: Some(vec![chosen]),
                        initial_peers: listed.seen_peers,
                        ..Default::default()
                    }),
                )
                .await
            {
                Ok(a) => a,
                Err(e) => {
                    let _ = tx.send(AppEvent::StreamError { stream_id: my_gen, err: e.to_string() });
                    ctx.request_repaint();
                    return;
                }
            };

            let Some(id) = added.id else {
                let _ = tx.send(AppEvent::StreamError { stream_id: my_gen, err: "Missing torrent id".into() });
                ctx.request_repaint();
                return;
            };

            let url = format!("http://127.0.0.1:{port}/torrents/{id}/stream/{chosen}");
            let _ = tx.send(AppEvent::StreamAttached { stream_id: my_gen, torrent_id: id, url: url.clone() });
            ctx.request_repaint();

            // Open a sequential FileStream from byte 0 so librqbit immediately
            // prioritizes pieces 0, 1, 2... (32 MB sequential lookahead)

            let target = if best_len > 0 { best_len.min(PREBUFFER_TARGET_BYTES) } else { PREBUFFER_TARGET_BYTES };
            if let Ok(mut pre) = api.api_stream(TorrentIdOrHash::Id(id), chosen).await {
                let mut got: u64 = 0;
                let mut buf = vec![0u8; 64 * 1024];
                let deadline = Instant::now() + Duration::from_secs(25);
                let mut last_ui = Instant::now();
                while got < target && Instant::now() < deadline {
                    if stream_gen.load(Ordering::SeqCst) != my_gen {
                        drop(pre);
                        let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(id)).await;
                        return;
                    }
                    let remain = (deadline.saturating_duration_since(Instant::now())).max(Duration::from_millis(200));
                    match tokio::time::timeout(remain.min(Duration::from_secs(2)), pre.read(&mut buf)).await {
                        Ok(Ok(0)) => break,
                        Ok(Ok(n)) => {
                            got += n as u64;
                            if last_ui.elapsed() > Duration::from_millis(180) {
                                last_ui = Instant::now();
                                let _ = tx.send(AppEvent::StreamBufferProgress { stream_id: my_gen, got, target });
                                ctx.request_repaint();
                            }
                        }
                        Ok(Err(_)) => break,
                        Err(_) => {
                            let _ = tx.send(AppEvent::StreamBufferProgress { stream_id: my_gen, got, target });
                            ctx.request_repaint();
                        }
                    }
                }
                // Drop pre-buffer stream right before launching the player so the player's
                // HTTP Range cursor owns librqbit's 32 MB sequential lookahead window.
                drop(pre);
            }

            if stream_gen.load(Ordering::SeqCst) != my_gen {
                let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(id)).await;
                return;
            }
            let _ = tx.send(AppEvent::StreamReady { stream_id: my_gen, url, title, torrent_id: id });
            ctx.request_repaint();
        });
    }

    fn stop_playback(&mut self) {
        self.stream_gen.fetch_add(1, Ordering::SeqCst);
        if let Some(id) = self.active_torrent_id.take() {
            let rq_holder = self.rqbit_api.clone();
            self.rt.spawn(async move {
                let guard = rq_holder.lock().await;
                if let Some((api, _)) = guard.as_ref() {
                    let _ = api.api_torrent_action_delete(TorrentIdOrHash::Id(id)).await;
                }
            });
        }
        self.active_stream = ActiveStream::default();
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        let cur_gen = self.stream_gen.load(Ordering::SeqCst);
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                AppEvent::CatalogLoaded { items, err } => {
                    self.items = items;
                    self.status_msg = err.unwrap_or_default();
                }
                AppEvent::ImageLoaded { url, img } => {
                    let tex = ctx.load_texture(&url, img, egui::TextureOptions::LINEAR);
                    self.images.insert(url, tex);
                }
                AppEvent::DetailReady { item_key, imdb_id, episodes, streams, err } => {
                    let mut auto_fetch: Option<(i32, i32, bool)> = None;
                    if let Some(sel) = &mut self.selected_item {
                        if sel.key() == item_key {
                            if !imdb_id.is_empty() {
                                sel.imdb_id = imdb_id.clone();
                            }
                            self.detail_episodes = episodes;
                            self.detail_streams = streams;
                            self.detail_selected_stream = 0;
                            self.detail_loading = false;
                            if let Some(e) = err {
                                self.status_msg = e;
                            }
                            if let Some(last) = self.detail_episodes.last().cloned() {
                                self.detail_selected_season = last.season;
                                auto_fetch = Some((last.season, last.episode, sel.is_anime));
                            }
                        }
                    }
                    if let Some((season, episode, is_anime)) = auto_fetch {
                        self.fetch_episode_streams(imdb_id, season, episode, is_anime, ctx.clone());
                    }
                }
                AppEvent::EpisodeStreams { streams } => {
                    self.detail_streams = streams;
                    self.detail_selected_stream = 0;
                    self.detail_loading = false;
                }
                AppEvent::TorrentResults { entries, err } => {
                    self.torrent_results = entries;
                    self.torrent_loading = false;
                    if let Some(e) = err {
                        self.status_msg = e;
                    }
                }
                AppEvent::StreamAttached { stream_id, torrent_id, url } => {
                    if stream_id == cur_gen {
                        self.active_torrent_id = Some(torrent_id);
                        self.active_stream.stream_url = url;
                        self.active_stream.status = "Buffering sequentially (piece 0)...".into();
                    }
                }
                AppEvent::StreamBufferProgress { stream_id, got, target } => {
                    if stream_id == cur_gen {
                        let pct = if target > 0 { (got as f32 / target as f32) * 100.0 } else { 0.0 };
                        self.active_stream.buffer_pct = pct.clamp(0.0, 100.0);
                        self.active_stream.status = format!(
                            "Pre-buffering sequentially: {} / {}",
                            format_bytes(got),
                            format_bytes(target)
                        );
                    }
                }
                AppEvent::StreamReady { stream_id, url, title, torrent_id } => {
                    if stream_id == cur_gen {
                        self.active_torrent_id = Some(torrent_id);
                        self.active_stream.buffering = false;
                        self.active_stream.buffer_pct = 100.0;
                        self.active_stream.stream_url = url.clone();
                        self.active_stream.status = "Streaming sequentially".into();
                        launch_player(&self.settings.default_player, &url, &title, &self.settings);
                    }
                }
                AppEvent::StreamError { stream_id, err } => {
                    if stream_id == cur_gen {
                        self.active_stream.buffering = false;
                        self.active_stream.status = format!("Error: {err}");
                        self.active_stream.active = false;
                    }
                }
                AppEvent::StreamStats { progress, speed_bps, peers } => {
                    self.active_stream.progress = progress;
                    self.active_stream.speed_bps = speed_bps;
                    self.active_stream.peers = peers;
                }
            }
        }

        if let Some(id) = self.active_torrent_id {
            if self.last_poll.elapsed() > Duration::from_secs(1) {
                self.last_poll = Instant::now();
                let rq_holder = self.rqbit_api.clone();
                let tx = self.tx.clone();
                let ctx_c = ctx.clone();
                self.rt.spawn(async move {
                    let guard = rq_holder.lock().await;
                    if let Some((api, _)) = guard.as_ref() {
                        if let Ok(stats) = api.api_stats_v1(TorrentIdOrHash::Id(id)) {
                            let v = serde_json::to_value(stats).unwrap_or(Value::Null);
                            let prog = v.get("progress_bytes").and_then(|x| x.as_f64()).unwrap_or(0.0);
                            let total = v.get("total_bytes").and_then(|x| x.as_f64()).unwrap_or(0.0);
                            let pct = if total > 0.0 { (prog / total) * 100.0 } else { 0.0 };
                            let mbps = v.pointer("/live/download_speed/mbps").and_then(|x| x.as_f64()).unwrap_or(0.0);
                            let peers = v.pointer("/live/snapshot/peer_stats/live").and_then(|x| x.as_u64()).unwrap_or(0);
                            let _ = tx.send(AppEvent::StreamStats {
                                progress: pct as f32,
                                speed_bps: (mbps * 125_000.0) as u64,
                                peers,
                            });
                            ctx_c.request_repaint();
                        }
                    }
                });
            }
        }
    }

    fn render_topbar(&mut self, ctx: &egui::Context) {
        let bar_frame = Frame::NONE
            .fill(PT_HEADER)
            .inner_margin(Margin::symmetric(20, 0))
            .stroke(Stroke::new(1.0, Color32::from_rgb(10, 11, 14)));

        TopBottomPanel::top("topbar")
            .exact_height(56.0)
            .frame(bar_frame)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // Brand emblem
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 5.5, PT_BLUE);
                    ui.painter().circle_stroke(dot_rect.center(), 7.0, Stroke::new(1.0, Color32::from_rgba_unmultiplied(45, 114, 217, 110)));
                    ui.add_space(2.0);
                    ui.label(RichText::new("Popcorn").font(FontId::proportional(17.5)).strong().color(Color32::WHITE));
                    ui.label(RichText::new("Time").font(FontId::proportional(17.5)).color(PT_BLUE));
                    ui.add_space(18.0);

                    // Popcorn Time underlined navigation tabs
                    for (t, label) in [
                        (Tab::Movies, "Movies"),
                        (Tab::Series, "TV Series"),
                        (Tab::Anime, "Anime"),
                        (Tab::Bookmarks, "Favorites"),
                        (Tab::Watched, "Watched"),
                        (Tab::Torrents, "Torrents"),
                    ] {
                        let active = self.tab == t && self.selected_item.is_none();
                        let font = FontId::proportional(13.5);
                        let text_w = ui.painter().layout_no_wrap(label.into(), font.clone(), Color32::WHITE).size().x;
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(text_w + 22.0, 54.0), Sense::click());
                        let color = if active || resp.hovered() { Color32::WHITE } else { PT_SUBTEXT };
                        ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font, color);
                        if active {
                            let underline = Rect::from_min_max(
                                Pos2::new(rect.left() + 6.0, rect.bottom() - 3.5),
                                Pos2::new(rect.right() - 6.0, rect.bottom()),
                            );
                            ui.painter().rect_filled(underline, CornerRadius::same(2), PT_BLUE);
                        }
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            self.selected_item = None;
                            self.tab = t;
                            self.catalog_query.clear();
                            self.fetch_catalog(ctx.clone());
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Settings button
                        let gear = ui.add(
                            egui::Button::new(RichText::new("Settings").size(12.5).color(PT_SUBTEXT))
                                .fill(PT_SURFACE)
                                .stroke(Stroke::new(1.0, PT_BORDER))
                                .corner_radius(CornerRadius::same(16)),
                        );
                        if gear.clicked() {
                            self.show_settings = true;
                        }

                        // Direct Torrents search bar (right next to catalog search)
                        let tor_frame = Frame::NONE
                            .fill(PT_INPUT)
                            .stroke(Stroke::new(1.0, Color32::from_rgb(45, 76, 128)))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(Margin::symmetric(10, 4));
                        tor_frame.show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Magnet").size(11.0).color(PT_BLUE));
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut self.torrent_query)
                                        .hint_text("Torrents...")
                                        .frame(false)
                                        .desired_width(115.0),
                                );
                                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    self.run_torrent_search(ctx.clone());
                                }
                            });
                        });

                        // Catalog Search bar
                        let cat_frame = Frame::NONE
                            .fill(PT_INPUT)
                            .stroke(Stroke::new(1.0, PT_BORDER))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(Margin::symmetric(10, 4));
                        cat_frame.show(ui, |ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut self.catalog_query)
                                    .hint_text("Search...")
                                    .frame(false)
                                    .desired_width(120.0),
                            );
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                self.selected_item = None;
                                if matches!(self.tab, Tab::Torrents | Tab::Bookmarks | Tab::Watched) {
                                    self.tab = Tab::Movies;
                                }
                                self.fetch_catalog(ctx.clone());
                            }
                        });

                        // Sort dropdown (only on catalog tabs)
                        if matches!(self.tab, Tab::Movies | Tab::Series | Tab::Anime) && self.selected_item.is_none() {
                            egui::ComboBox::from_id_salt("sort_combo")
                                .width(105.0)
                                .selected_text(RichText::new(self.sort.label()).size(12.5))
                                .show_ui(ui, |ui| {
                                    for sk in [SortKind::Trending, SortKind::Popularity, SortKind::Latest, SortKind::Rating] {
                                        if ui.selectable_value(&mut self.sort, sk, sk.label()).clicked() {
                                            self.fetch_catalog(ctx.clone());
                                        }
                                    }
                                });
                        }
                    });
                });
            });
    }

    fn render_stream_bar(&mut self, ctx: &egui::Context) {
        let bar_frame = Frame::NONE
            .fill(PT_HEADER)
            .inner_margin(Margin::symmetric(20, 10))
            .stroke(Stroke::new(1.0, Color32::from_rgb(35, 58, 96)));

        TopBottomPanel::bottom("stream_bar").frame(bar_frame).show(ctx, |ui| {
            ui.horizontal(|ui| {
                // SEQUENTIAL badge
                Frame::NONE
                    .fill(Color32::from_rgb(20, 46, 84))
                    .stroke(Stroke::new(1.0, PT_BLUE))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(RichText::new("SEQ").size(10.0).strong().color(Color32::from_rgb(130, 185, 255)));
                    });

                ui.label(RichText::new(&self.active_stream.title).strong().color(Color32::WHITE));
                ui.label(RichText::new("·").color(PT_MUTED));
                ui.label(RichText::new(&self.active_stream.status).size(12.5).color(PT_SUBTEXT));
                ui.label(RichText::new(format!(
                    "· {:.1}% · {}/s · {} peers",
                    self.active_stream.progress,
                    format_bytes(self.active_stream.speed_bps),
                    self.active_stream.peers
                )).size(12.0).color(PT_MUTED));

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let stop_btn = ui.add(
                        egui::Button::new(RichText::new("Stop").color(Color32::WHITE).size(12.0))
                            .fill(PT_RED)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(5)),
                    );
                    if stop_btn.clicked() {
                        self.stop_playback();
                    }
                    if !self.active_stream.stream_url.is_empty() && !self.active_stream.buffering {
                        let open_btn = ui.add(
                            egui::Button::new(RichText::new("Open Player").color(Color32::WHITE).size(12.0))
                                .fill(PT_BLUE)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(5)),
                        );
                        if open_btn.clicked() {
                            launch_player(&self.settings.default_player, &self.active_stream.stream_url, &self.active_stream.title, &self.settings);
                        }
                    }
                });
            });
            ui.add_space(5.0);
            let frac = if self.active_stream.buffering {
                (self.active_stream.buffer_pct / 100.0).clamp(0.0, 1.0)
            } else {
                (self.active_stream.progress / 100.0).clamp(0.0, 1.0)
            };
            let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 5.0), Sense::hover());
            ui.painter().rect_filled(bar_rect, CornerRadius::same(3), Color32::from_rgb(38, 42, 52));
            if frac > 0.0 {
                let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(bar_rect.width() * frac, bar_rect.height()));
                ui.painter().rect_filled(fill_rect, CornerRadius::same(3), PT_BLUE);
            }
        });
    }

    fn render_poster_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let items_snapshot = self.items.clone();
        if items_snapshot.is_empty() && self.status_msg.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Nothing here yet.").size(15.0).color(PT_MUTED));
            });
            return;
        }
        for it in &items_snapshot {
            if !it.poster.is_empty() {
                self.request_image(&it.poster, ctx.clone());
            }
        }

        let card_w = 172.0;
        let poster_h = 258.0;
        let gap_x = 18.0;
        let gap_y = 22.0;
        let avail_w = ui.available_width();
        let cols = (((avail_w + gap_x) / (card_w + gap_x)).floor() as usize).max(1);
        let row_w = cols as f32 * card_w + (cols.saturating_sub(1)) as f32 * gap_x;
        let side_pad = ((avail_w - row_w) * 0.5).max(0.0);

        ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.add_space(6.0);
            for chunk in items_snapshot.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.add_space(side_pad);
                    for item in chunk {
                        let card_size = Vec2::new(card_w, poster_h + 44.0);
                        let (full_rect, resp) = ui.allocate_exact_size(card_size, Sense::click());
                        let hovered = resp.hovered();
                        if hovered {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }

                        let lift = if hovered { -3.0 } else { 0.0 };
                        let poster_rect = Rect::from_min_size(
                            Pos2::new(full_rect.left(), full_rect.top() + lift),
                            Vec2::new(card_w, poster_h),
                        );

                        let painter = ui.painter();
                        // Card shadow / background
                        painter.rect_filled(poster_rect, CornerRadius::same(6), PT_SURFACE);

                        if let Some(tex) = self.images.get(&item.poster) {
                            let uv = uv_cover(tex.size_vec2(), poster_rect.size());
                            painter.image(tex.id(), poster_rect, uv, Color32::WHITE);
                        } else {
                            let galley = painter.layout(
                                item.title.clone(),
                                FontId::proportional(13.0),
                                PT_MUTED,
                                card_w - 20.0,
                            );
                            painter.galley(
                                Pos2::new(poster_rect.center().x - galley.size().x * 0.5, poster_rect.center().y - galley.size().y * 0.5),
                                galley,
                                PT_MUTED,
                            );
                        }

                        // Subtle dark bottom scrim on poster
                        let scrim = Rect::from_min_max(
                            Pos2::new(poster_rect.left(), poster_rect.bottom() - 60.0),
                            poster_rect.max,
                        );
                        paint_vertical_gradient(
                            painter,
                            scrim,
                            Color32::TRANSPARENT,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 150),
                        );

                        // Watched badge (top-left)
                        if self.is_watched(item) {
                            let wr = Rect::from_min_size(Pos2::new(poster_rect.left() + 8.0, poster_rect.top() + 8.0), Vec2::new(56.0, 20.0));
                            painter.rect_filled(wr, CornerRadius::same(4), Color32::from_rgba_unmultiplied(92, 184, 92, 230));
                            painter.text(wr.center(), Align2::CENTER_CENTER, "WATCHED", FontId::proportional(9.5), Color32::WHITE);
                        }

                        // Floating rating pill (top-right)
                        if item.rating > 0.0 {
                            let badge_txt = format!("★ {:.1}", item.rating);
                            let br = Rect::from_min_size(Pos2::new(poster_rect.right() - 52.0, poster_rect.top() + 8.0), Vec2::new(44.0, 20.0));
                            painter.rect_filled(br, CornerRadius::same(4), Color32::from_rgba_unmultiplied(0, 0, 0, 200));
                            painter.text(br.center(), Align2::CENTER_CENTER, badge_txt, FontId::proportional(10.5), PT_GOLD);
                        }

                        // Hover overlay + play circle (classic Popcorn Time hover state)
                        if hovered {
                            painter.rect_filled(poster_rect, CornerRadius::same(6), Color32::from_rgba_unmultiplied(11, 19, 31, 125));
                            painter.circle_filled(poster_rect.center(), 24.0, Color32::from_rgba_unmultiplied(45, 114, 217, 235));
                            let c = poster_rect.center();
                            let tri = vec![
                                Pos2::new(c.x - 6.0, c.y - 10.0),
                                Pos2::new(c.x - 6.0, c.y + 10.0),
                                Pos2::new(c.x + 10.0, c.y),
                            ];
                            painter.add(egui::Shape::convex_polygon(tri, Color32::WHITE, Stroke::NONE));
                            painter.rect_stroke(poster_rect, CornerRadius::same(6), Stroke::new(2.0, PT_BLUE), StrokeKind::Inside);
                        } else {
                            painter.rect_stroke(poster_rect, CornerRadius::same(6), Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 22)), StrokeKind::Inside);
                        }

                        // Title & year beneath poster
                        let title_pos = Pos2::new(full_rect.left() + 2.0, poster_rect.bottom() + 8.0);
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            item.title.clone(),
                            FontId::proportional(13.0),
                            if hovered { Color32::WHITE } else { Color32::from_rgb(232, 234, 238) },
                        );
                        job.wrap = egui::text::TextWrapping {
                            max_width: card_w - 4.0,
                            max_rows: 1,
                            break_anywhere: false,
                            overflow_character: Some('…'),
                        };
                        let title_galley = painter.layout_job(job);
                        painter.galley(title_pos, title_galley, PT_TEXT);

                        let sub = if item.year.is_empty() {
                            if item.kind == "movie" { "Movie".into() } else { "Series".into() }
                        } else {
                            item.year.clone()
                        };
                        painter.text(
                            Pos2::new(full_rect.left() + 2.0, poster_rect.bottom() + 26.0),
                            Align2::LEFT_TOP,
                            sub,
                            FontId::proportional(11.5),
                            PT_MUTED,
                        );

                        if resp.clicked() {
                            self.open_detail(item.clone(), ctx.clone());
                        }
                        ui.add_space(gap_x);
                    }
                });
                ui.add_space(gap_y);
            }
            ui.add_space(20.0);
        });
    }

    fn render_detail_page(&mut self, sel: MediaItem, ui: &mut egui::Ui, ctx: &egui::Context) {
        if !sel.backdrop.is_empty() {
            self.request_image(&sel.backdrop, ctx.clone());
        }
        if !sel.poster.is_empty() {
            self.request_image(&sel.poster, ctx.clone());
        }

        let avail = ui.available_rect_before_wrap();
        // Full-bleed TMDB backdrop fading into Popcorn Time #17181b background
        let hero_h = (avail.height() * 0.56).clamp(260.0, 440.0);
        let hero_rect = Rect::from_min_size(avail.min, Vec2::new(avail.width(), hero_h));
        let bg_painter = ui.painter();
        if let Some(tex) = self.images.get(&sel.backdrop) {
            let uv = uv_cover(tex.size_vec2(), hero_rect.size());
            bg_painter.image(tex.id(), hero_rect, uv, Color32::from_rgba_unmultiplied(255, 255, 255, 130));
        } else {
            bg_painter.rect_filled(hero_rect, CornerRadius::ZERO, Color32::from_rgb(16, 20, 28));
        }
        paint_vertical_gradient(
            bg_painter,
            hero_rect,
            Color32::from_rgba_unmultiplied(23, 24, 27, 110),
            PT_BG,
        );

        ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                let back = ui.add(
                    egui::Button::new(RichText::new("←  Back").size(13.0).color(Color32::WHITE))
                        .fill(Color32::from_rgba_unmultiplied(15, 16, 20, 210))
                        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 35)))
                        .corner_radius(CornerRadius::same(18)),
                );
                if back.clicked() {
                    self.selected_item = None;
                }
            });

            ui.add_space(28.0);
            ui.horizontal_top(|ui| {
                ui.add_space(32.0);
                // Large crisp poster
                let poster_size = Vec2::new(210.0, 315.0);
                let (pr, _) = ui.allocate_exact_size(poster_size, Sense::hover());
                ui.painter().rect_filled(pr, CornerRadius::same(8), PT_SURFACE);
                if let Some(tex) = self.images.get(&sel.poster) {
                    let uv = uv_cover(tex.size_vec2(), pr.size());
                    ui.painter().image(tex.id(), pr, uv, Color32::WHITE);
                }
                ui.painter().rect_stroke(pr, CornerRadius::same(8), Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 35)), StrokeKind::Inside);

                ui.add_space(28.0);

                // Metadata + actions column
                ui.vertical(|ui| {
                    let info_w = (ui.available_width() - 36.0).max(320.0);
                    ui.set_max_width(info_w);

                    ui.label(RichText::new(&sel.title).font(FontId::proportional(32.0)).strong().color(Color32::WHITE));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if !sel.year.is_empty() {
                            ui.label(RichText::new(&sel.year).size(13.5).color(PT_SUBTEXT));
                            ui.label(RichText::new("·").color(PT_MUTED));
                        }
                        if sel.rating > 0.0 {
                            ui.label(RichText::new(format!("★ {:.1} / 10", sel.rating)).size(13.5).color(PT_GOLD));
                            ui.label(RichText::new("·").color(PT_MUTED));
                        }
                        ui.label(RichText::new(if sel.kind == "movie" { "Movie" } else if sel.is_anime { "Anime Series" } else { "TV Series" }).size(13.0).color(PT_BLUE));
                        if !sel.imdb_id.is_empty() {
                            ui.label(RichText::new("·").color(PT_MUTED));
                            ui.label(RichText::new(&sel.imdb_id).size(12.0).color(PT_MUTED));
                        }
                    });
                    ui.add_space(12.0);
                    ui.label(RichText::new(&sel.overview).size(14.0).color(PT_SUBTEXT));
                    ui.add_space(18.0);

                    // Primary Watch Now + Player + Quality + Bookmark + Watched bar
                    let selected_stream = self.detail_streams.get(self.detail_selected_stream).cloned();
                    ui.horizontal_wrapped(|ui| {
                        let watch_btn = ui.add_enabled(
                            selected_stream.is_some(),
                            egui::Button::new(RichText::new("  ▶   Watch Now  ").size(14.5).strong().color(Color32::WHITE))
                                .fill(PT_BLUE)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(150.0, 38.0)),
                        );
                        if watch_btn.clicked() {
                            if let Some(s) = selected_stream.clone() {
                                self.start_playback(s.magnet, sel.title.clone(), s.file, ctx.clone());
                            }
                        }

                        // Quality/Stream picker dropdown
                        if !self.detail_streams.is_empty() {
                            let cur_label = selected_stream
                                .as_ref()
                                .map(|s| format!("{} · ▲{} · {}", s.quality, s.seeds, s.size))
                                .unwrap_or_else(|| "Choose stream".into());
                            egui::ComboBox::from_id_salt("quality_combo")
                                .width(205.0)
                                .selected_text(cur_label)
                                .show_ui(ui, |ui| {
                                    for (i, s) in self.detail_streams.iter().enumerate() {
                                        let lbl = format!("[{}] ▲{} · {} · {}", s.quality, s.seeds, s.size, s.provider);
                                        ui.selectable_value(&mut self.detail_selected_stream, i, lbl);
                                    }
                                });
                        }

                        // Player dropdown
                        let cur_player = self
                            .players
                            .iter()
                            .find(|p| p.id == self.settings.default_player)
                            .map(|p| p.name.as_str())
                            .unwrap_or("Player");
                        egui::ComboBox::from_id_salt("player_combo")
                            .width(120.0)
                            .selected_text(cur_player)
                            .show_ui(ui, |ui| {
                                for p in &self.players {
                                    if ui.selectable_value(&mut self.settings.default_player, p.id.clone(), &p.name).clicked() {
                                        save_settings(&self.settings);
                                    }
                                }
                            });

                        let bm_lbl = if self.is_bookmarked(&sel) { "★ Favorited" } else { "☆ Favorite" };
                        if ui.add(egui::Button::new(bm_lbl).fill(PT_SURFACE).corner_radius(CornerRadius::same(6))).clicked() {
                            let k = sel.key();
                            if self.is_bookmarked(&sel) {
                                self.user_state.bookmarks.retain(|x| x.key() != k);
                            } else {
                                self.user_state.bookmarks.insert(0, sel.clone());
                            }
                            save_user_state(&self.user_state);
                        }

                        let w_lbl = if self.is_watched(&sel) { "✓ Watched" } else { "Mark Watched" };
                        if ui.add(egui::Button::new(w_lbl).fill(PT_SURFACE).corner_radius(CornerRadius::same(6))).clicked() {
                            let k = sel.key();
                            if self.is_watched(&sel) {
                                self.user_state.watched.retain(|x| x.key() != k);
                            } else {
                                self.user_state.watched.insert(0, sel.clone());
                            }
                            save_user_state(&self.user_state);
                        }

                        if !self.detail_streams.is_empty() {
                            let more_lbl = if self.detail_show_more { "Hide Streams" } else { "More Streams" };
                            if ui.add(egui::Button::new(more_lbl).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0, PT_BORDER)).corner_radius(CornerRadius::same(6))).clicked() {
                                self.detail_show_more = !self.detail_show_more;
                            }
                        }
                    });

                    ui.add_space(6.0);
                    if self.detail_loading {
                        ui.label(RichText::new("Fetching live streams...").size(12.5).color(PT_BLUE));
                    } else if self.detail_streams.is_empty() {
                        ui.label(RichText::new("No streams found yet for this title/episode.").size(12.5).color(PT_MUTED));
                    } else if let Some(s) = &selected_stream {
                        ui.label(RichText::new(format!("Top stream: {}  ({})", s.title, s.provider)).size(12.0).color(PT_MUTED));
                    }
                });
            });

            ui.add_space(22.0);

            // Series / Anime 2-column Popcorn Time episode & stream picker
            if !self.detail_episodes.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(32.0);
                    let mut seasons: Vec<i32> = self.detail_episodes.iter().map(|e| e.season).collect();
                    seasons.sort();
                    seasons.dedup();
                    ui.label(RichText::new("EPISODES").font(FontId::proportional(12.0)).strong().color(PT_MUTED));
                    ui.add_space(10.0);
                    egui::ComboBox::from_id_salt("season_combo")
                        .selected_text(format!("Season {}", self.detail_selected_season))
                        .show_ui(ui, |ui| {
                            for s in seasons {
                                ui.selectable_value(&mut self.detail_selected_season, s, format!("Season {s}"));
                            }
                        });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(32.0);
                    let list_w = (ui.available_width() - 64.0).max(400.0);
                    Frame::NONE
                        .fill(Color32::from_rgb(19, 20, 24))
                        .stroke(Stroke::new(1.0, PT_BORDER))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_width(list_w);
                            ScrollArea::vertical().id_salt("ep_scroll").max_height(240.0).show(ui, |ui| {
                                for ep in self.detail_episodes.clone() {
                                    if ep.season != self.detail_selected_season {
                                        continue;
                                    }
                                    let active = self.detail_selected_ep == Some((ep.season, ep.episode));
                                    let row_bg = if active { PT_SURFACE_HOVER } else { Color32::TRANSPARENT };
                                    let (rr, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
                                    if active || resp.hovered() {
                                        ui.painter().rect_filled(rr, CornerRadius::same(5), if active { row_bg } else { PT_SURFACE });
                                    }
                                    if active {
                                        ui.painter().rect_filled(
                                            Rect::from_min_size(rr.min, Vec2::new(3.5, rr.height())),
                                            CornerRadius::same(2),
                                            PT_BLUE,
                                        );
                                    }
                                    ui.painter().text(
                                        Pos2::new(rr.left() + 14.0, rr.center().y),
                                        Align2::LEFT_CENTER,
                                        format!("{}  ·  {}", ep.episode, ep.title),
                                        FontId::proportional(13.0),
                                        if active || resp.hovered() { Color32::WHITE } else { PT_SUBTEXT },
                                    );
                                    ui.painter().text(
                                        Pos2::new(rr.right() - 12.0, rr.center().y),
                                        Align2::RIGHT_CENTER,
                                        &ep.released,
                                        FontId::proportional(11.5),
                                        PT_MUTED,
                                    );
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if resp.clicked() {
                                        self.fetch_episode_streams(sel.imdb_id.clone(), ep.season, ep.episode, sel.is_anime, ctx.clone());
                                    }
                                }
                            });
                        });
                });
                ui.add_space(16.0);
            }

            // Expandable stream table (always shown if More Streams clicked, or for movies)
            if (self.detail_show_more || self.detail_episodes.is_empty()) && !self.detail_streams.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(32.0);
                    ui.label(RichText::new("AVAILABLE STREAMS (SEQUENTIAL)").font(FontId::proportional(11.5)).strong().color(PT_MUTED));
                });
                ui.add_space(6.0);
                let streams_snap = self.detail_streams.clone();
                ui.horizontal(|ui| {
                    ui.add_space(32.0);
                    let w = (ui.available_width() - 64.0).max(400.0);
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        for (idx, s) in streams_snap.into_iter().enumerate() {
                            self.render_stream_row(ui, idx, &s, &sel.title, ctx.clone());
                            ui.add_space(4.0);
                        }
                    });
                });
            }
            ui.add_space(28.0);
        });
    }

    fn render_stream_row(&mut self, ui: &mut egui::Ui, idx: usize, s: &StreamEntry, play_title: &str, ctx: egui::Context) {
        let selected = idx == self.detail_selected_stream && self.selected_item.is_some();
        let frame = Frame::NONE
            .fill(if selected { PT_SURFACE_HOVER } else { PT_SURFACE })
            .stroke(Stroke::new(1.0, if selected { PT_BLUE } else { PT_BORDER }))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(12, 8));

        frame.show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let play = ui.add(
                    egui::Button::new(RichText::new("Play").size(12.0).strong().color(Color32::WHITE))
                        .fill(PT_BLUE)
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(5)),
                );
                if play.clicked() {
                    self.start_playback(s.magnet.clone(), play_title.to_string(), s.file.clone(), ctx);
                }

                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    // Quality pill
                    Frame::NONE
                        .fill(Color32::from_rgb(20, 46, 84))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&s.quality).size(11.0).strong().color(Color32::from_rgb(130, 185, 255)));
                        });

                    ui.label(RichText::new(format!("▲ {}", s.seeds)).size(12.0).strong().color(PT_GREEN));
                    if !s.size.is_empty() {
                        ui.label(RichText::new(&s.size).size(12.0).color(PT_MUTED));
                    }
                    ui.label(RichText::new(format!("[{}]", s.provider)).size(11.0).color(PT_MUTED));
                    ui.add(egui::Label::new(RichText::new(&s.title).size(12.5).color(PT_TEXT)).truncate());
                });
            });
        });
    }

    fn render_torrents_page(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.label(RichText::new("Direct Torrent Search").font(FontId::proportional(20.0)).strong().color(Color32::WHITE));
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            egui::ComboBox::from_id_salt("tor_cat_combo")
                .width(100.0)
                .selected_text(&self.torrent_category)
                .show_ui(ui, |ui| {
                    for c in ["All", "Movies", "Series", "Anime"] {
                        ui.selectable_value(&mut self.torrent_category, c.to_string(), c);
                    }
                });
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.torrent_query)
                    .hint_text("Search apibay / yts.pw or paste magnet:...")
                    .desired_width(420.0),
            );
            let search_clicked = ui.add(
                egui::Button::new(RichText::new("Search").strong().color(Color32::WHITE))
                    .fill(PT_BLUE)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(6)),
            ).clicked();
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || search_clicked {
                self.run_torrent_search(ctx.clone());
            }
        });
        ui.add_space(12.0);
        if self.torrent_loading {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label(RichText::new("Searching live torrent indexes...").color(PT_BLUE));
            });
            return;
        }
        let res = self.torrent_results.clone();
        ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                let w = (ui.available_width() - 48.0).max(400.0);
                ui.vertical(|ui| {
                    ui.set_width(w);
                    for (idx, s) in res.into_iter().enumerate() {
                        self.render_stream_row(ui, idx, &s, &s.title, ctx.clone());
                        ui.add_space(5.0);
                    }
                });
            });
            ui.add_space(20.0);
        });
    }
}

impl eframe::App for PopcornEguiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        if self.active_stream.active {
            ctx.request_repaint_after(Duration::from_millis(500));
        }

        self.render_topbar(ctx);
        if self.active_stream.active {
            self.render_stream_bar(ctx);
        }

        CentralPanel::default()
            .frame(Frame::NONE.fill(PT_BG).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                if let Some(sel) = self.selected_item.clone() {
                    self.render_detail_page(sel, ui, ctx);
                } else {
                    if !self.status_msg.is_empty() {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.add_space(24.0);
                            ui.label(RichText::new(&self.status_msg).color(PT_RED));
                        });
                    }
                    if self.tab == Tab::Torrents {
                        self.render_torrents_page(ui, ctx);
                    } else {
                        ui.add_space(12.0);
                        self.render_poster_grid(ui, ctx);
                    }
                }
            });

        // Settings modal
        if self.show_settings {
            let mut keep_open = true;
            egui::Window::new("Settings")
                .open(&mut keep_open)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(Vec2::new(480.0, 310.0))
                .show(ctx, |ui| {
                    ui.label(RichText::new("TMDB v3 API Key (blank = auto-detect from env / Popcorn Time)").size(12.5).color(PT_MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.settings.tmdb_key).desired_width(f32::INFINITY));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Torrentio URL").size(12.5).color(PT_MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.settings.torrentio_base).desired_width(f32::INFINITY));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Custom Player Executable Path (optional)").size(12.5).color(PT_MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.settings.custom_player_path).desired_width(f32::INFINITY));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Temp Download Folder (blank = system temp)").size(12.5).color(PT_MUTED));
                    ui.add(egui::TextEdit::singleline(&mut self.settings.download_dir).desired_width(f32::INFINITY));
                    ui.add_space(14.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let save_btn = ui.add(
                            egui::Button::new(RichText::new("  Save  ").strong().color(Color32::WHITE))
                                .fill(PT_BLUE)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(6)),
                        );
                        if save_btn.clicked() {
                            save_settings(&self.settings);
                            self.players = detect_players(&self.settings);
                            if self.settings.tmdb_key.trim().is_empty() {
                                self.settings.tmdb_key = autodetect_tmdb_key();
                            }
                            self.fetch_catalog(ctx.clone());
                            self.show_settings = false;
                        }
                    });
                });
            if !keep_open {
                self.show_settings = false;
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 780.0])
            .with_min_inner_size([920.0, 560.0])
            .with_title("Popcorn Native (Rust + egui)"),
        ..Default::default()
    };
    eframe::run_native(
        "Popcorn Native (Rust + egui)",
        options,
        Box::new(|cc| Ok(Box::new(PopcornEguiApp::new(cc)))),
    )
}
