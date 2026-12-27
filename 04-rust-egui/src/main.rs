#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{self, CentralPanel, Color32, ColorImage, RichText, ScrollArea, TextureHandle, TopBottomPanel, Vec2};
use librqbit::api::{Api, TorrentIdOrHash};
use librqbit::http_api::{HttpApi, HttpApiOptions};
use librqbit::{AddTorrent, AddTorrentOptions, Session};
use librqbit_dualstack_sockets::TcpListener as RqTcpListener;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TMDB_BASE: &str = "https://api.themoviedb.org/3";
const TMDB_IMG: &str = "https://image.tmdb.org/t/p/w342";
const CINEMETA_BASE: &str = "https://v3-cinemeta.strem.io";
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
    #[serde(default)]
    default_player: String,
    #[serde(default)]
    custom_player_path: String,
    #[serde(default)]
    download_dir: String,
}

fn default_torrentio() -> String {
    "https://torrentio.strem.fun/".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tmdb_key: String::new(),
            torrentio_base: default_torrentio(),
            default_player: "vlc".to_string(),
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
    title: String,
    status: String,
    progress: f32,
    speed_bps: u64,
    peers: u64,
    stream_url: String,
}

enum AppEvent {
    CatalogLoaded { items: Vec<MediaItem>, err: Option<String> },
    PosterLoaded { url: String, img: ColorImage },
    DetailReady { item_key: String, imdb_id: String, episodes: Vec<EpisodeItem>, streams: Vec<StreamEntry>, err: Option<String> },
    EpisodeStreams { streams: Vec<StreamEntry> },
    TorrentResults { entries: Vec<StreamEntry>, err: Option<String> },
    StreamStarted { url: String, title: String, torrent_id: usize, rq_port: u16, err: Option<String> },
    StreamStats { progress: f32, speed_bps: u64, peers: u64, active: bool },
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
            cmd.args(["--no-video-title-show", &format!("--meta-title={title}"), url]);
        } else if p.id == "mpv" || p.id == "mpvnet" {
            cmd.args([&format!("--force-media-title={title}"), url]);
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
        return String::new();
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

fn build_magnet(hash: &str, name: &str, sources: &[String]) -> String {
    let mut trs: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |t: &str| {
        let clean = t.strip_prefix("tracker:").unwrap_or(t).trim();
        if (clean.starts_with("udp://") || clean.starts_with("http://") || clean.starts_with("https://") || clean.starts_with("wss://"))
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
    // Lightweight date using std::time (UTC)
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

// Howard Hinnant's civil-from-days algorithm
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

struct PopcornEguiApp {
    rt: Arc<tokio::runtime::Runtime>,
    http: reqwest::Client,
    tx: Sender<AppEvent>,
    rx: Receiver<AppEvent>,
    rqbit_api: Arc<tokio::sync::Mutex<Option<(Api, u16)>>>,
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
    posters: HashMap<String, TextureHandle>,
    poster_requested: HashSet<String>,

    selected_item: Option<MediaItem>,
    detail_episodes: Vec<EpisodeItem>,
    detail_selected_season: i32,
    detail_selected_ep: Option<(i32, i32)>,
    detail_streams: Vec<StreamEntry>,
    detail_loading: bool,

    torrent_results: Vec<StreamEntry>,
    torrent_loading: bool,

    show_settings: bool,
    active_stream: ActiveStream,
    last_poll: Instant,
}

impl PopcornEguiApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(15, 17, 23);
        visuals.window_fill = Color32::from_rgb(20, 24, 33);
        cc.egui_ctx.set_visuals(visuals);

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
            posters: HashMap::new(),
            poster_requested: HashSet::new(),
            selected_item: None,
            detail_episodes: Vec::new(),
            detail_selected_season: 1,
            detail_selected_ep: None,
            detail_streams: Vec::new(),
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
            self.status_msg = "No TMDB API key found — click Settings to add a free TMDB v3 API key.".into();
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
                                    .map(|p| format!("{TMDB_IMG}{p}"))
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

    fn request_poster(&mut self, url: &str, ctx: egui::Context) {
        if url.is_empty() || self.posters.contains_key(url) || self.poster_requested.contains(url) {
            return;
        }
        self.poster_requested.insert(url.to_string());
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
                        let _ = tx.send(AppEvent::PosterLoaded { url: u, img });
                        ctx.request_repaint();
                    }
                }
            }
        });
    }

    fn open_detail(&mut self, item: MediaItem, ctx: egui::Context) {
        let key = item.key();
        let tmdb_key = self.settings.tmdb_key.clone();
        let tor_base = {
            let b = self.settings.torrentio_base.trim().to_string();
            if b.ends_with('/') { b } else { format!("{b}/") }
        };
        self.selected_item = Some(item.clone());
        self.detail_episodes.clear();
        self.detail_streams.clear();
        self.detail_selected_ep = None;
        self.detail_loading = true;

        let http = self.http.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let mut imdb = item.imdb_id.clone();
            if imdb.is_empty() && item.tmdb_id > 0 && !tmdb_key.is_empty() {
                let kind_seg = if item.kind == "movie" { "movie" } else { "tv" };
                let u = format!("{TMDB_BASE}/{kind_seg}/{}/external_ids?api_key={}", item.tmdb_id, urlencoding::encode(&tmdb_key));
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
        self.active_stream = ActiveStream {
            active: true,
            title: title.clone(),
            status: "Starting librqbit & fetching metadata...".into(),
            progress: 0.0,
            speed_bps: 0,
            peers: 0,
            stream_url: String::new(),
        };
        let rq_holder = self.rqbit_api.clone();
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
                let session = match Session::new(out_dir).await {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = tx.send(AppEvent::StreamStarted { url: String::new(), title, torrent_id: 0, rq_port: 0, err: Some(e.to_string()) });
                        ctx.request_repaint();
                        return;
                    }
                };
                let api = Api::new(session, None, None);
                let http_api = HttpApi::new(api.clone(), Some(HttpApiOptions { allow_create: true, ..Default::default() }));
                let listener = match RqTcpListener::bind_tcp("127.0.0.1:0".parse().unwrap(), Default::default()) {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = tx.send(AppEvent::StreamStarted { url: String::new(), title, torrent_id: 0, rq_port: 0, err: Some(e.to_string()) });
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

            match api.api_add_torrent(AddTorrent::from_url(&magnet), Some(AddTorrentOptions { overwrite: true, ..Default::default() })).await {
                Ok(added) => {
                    let Some(id) = added.id else {
                        let _ = tx.send(AppEvent::StreamStarted { url: String::new(), title, torrent_id: 0, rq_port: port, err: Some("Missing torrent id".into()) });
                        return;
                    };
                    let files = added.details.files.unwrap_or_default();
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
                    let mut only = HashSet::new();
                    only.insert(chosen);
                    let _ = api.api_torrent_action_update_only_files(TorrentIdOrHash::Id(id), &only).await;
                    let url = format!("http://127.0.0.1:{port}/torrents/{id}/stream/{chosen}");
                    let _ = tx.send(AppEvent::StreamStarted { url, title, torrent_id: id, rq_port: port, err: None });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::StreamStarted { url: String::new(), title, torrent_id: 0, rq_port: port, err: Some(e.to_string()) });
                }
            }
            ctx.request_repaint();
        });
    }

    fn stop_playback(&mut self) {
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
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                AppEvent::CatalogLoaded { items, err } => {
                    self.items = items;
                    self.status_msg = err.unwrap_or_default();
                }
                AppEvent::PosterLoaded { url, img } => {
                    let tex = ctx.load_texture(&url, img, egui::TextureOptions::LINEAR);
                    self.posters.insert(url, tex);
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
                    self.detail_loading = false;
                }
                AppEvent::TorrentResults { entries, err } => {
                    self.torrent_results = entries;
                    self.torrent_loading = false;
                    if let Some(e) = err {
                        self.status_msg = e;
                    }
                }
                AppEvent::StreamStarted { url, title, torrent_id, rq_port: _, err } => {
                    if let Some(e) = err {
                        self.active_stream.status = format!("Error: {e}");
                        self.active_stream.active = false;
                    } else {
                        self.active_torrent_id = Some(torrent_id);
                        self.active_stream.stream_url = url.clone();
                        self.active_stream.status = "Streaming".into();
                        launch_player(&self.settings.default_player, &url, &title, &self.settings);
                    }
                }
                AppEvent::StreamStats { progress, speed_bps, peers, active } => {
                    self.active_stream.progress = progress;
                    self.active_stream.speed_bps = speed_bps;
                    self.active_stream.peers = peers;
                    if !active {
                        self.active_stream.active = false;
                    }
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
                                active: true,
                            });
                            ctx_c.request_repaint();
                        }
                    }
                });
            }
        }
    }
}

impl eframe::App for PopcornEguiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);

        TopBottomPanel::top("topbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Popcorn Native").strong().size(16.0).color(Color32::from_rgb(96, 165, 250)));
                ui.label(RichText::new("egui + librqbit").small().color(Color32::GRAY));
                ui.separator();

                for (t, label) in [
                    (Tab::Movies, "Movies"),
                    (Tab::Series, "Series"),
                    (Tab::Anime, "Anime"),
                    (Tab::Bookmarks, "Saved"),
                    (Tab::Watched, "Watched"),
                    (Tab::Torrents, "Torrents"),
                ] {
                    if ui.selectable_label(self.tab == t, label).clicked() {
                        self.tab = t;
                        self.catalog_query.clear();
                        self.fetch_catalog(ctx.clone());
                    }
                }

                ui.separator();
                egui::ComboBox::from_id_salt("sort_combo")
                    .selected_text(self.sort.label())
                    .show_ui(ui, |ui| {
                        for sk in [SortKind::Trending, SortKind::Popularity, SortKind::Latest, SortKind::Rating] {
                            if ui.selectable_value(&mut self.sort, sk, sk.label()).clicked() {
                                self.fetch_catalog(ctx.clone());
                            }
                        }
                    });

                let cat_resp = ui.add(egui::TextEdit::singleline(&mut self.catalog_query).hint_text("Search...").desired_width(130.0));
                if cat_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    if matches!(self.tab, Tab::Torrents | Tab::Bookmarks | Tab::Watched) {
                        self.tab = Tab::Movies;
                    }
                    self.fetch_catalog(ctx.clone());
                }

                let tor_resp = ui.add(egui::TextEdit::singleline(&mut self.torrent_query).hint_text("Torrents...").desired_width(130.0));
                if tor_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.run_torrent_search(ctx.clone());
                }

                if ui.button("Settings").clicked() {
                    self.show_settings = true;
                }
            });
            ui.add_space(4.0);
        });

        if self.active_stream.active {
            TopBottomPanel::bottom("stream_bar").show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&self.active_stream.title).strong());
                    ui.label(format!(
                        "{} · {:.1}% · {}/s · {} peers",
                        self.active_stream.status,
                        self.active_stream.progress,
                        format_bytes(self.active_stream.speed_bps),
                        self.active_stream.peers
                    ));
                    if !self.active_stream.stream_url.is_empty() && ui.button("Re-open Player").clicked() {
                        launch_player(&self.settings.default_player, &self.active_stream.stream_url, &self.active_stream.title, &self.settings);
                    }
                    if ui.button("Stop").clicked() {
                        self.stop_playback();
                    }
                });
                ui.add(egui::ProgressBar::new((self.active_stream.progress / 100.0).clamp(0.0, 1.0)));
                ui.add_space(4.0);
            });
        }

        CentralPanel::default().show(ctx, |ui| {
            if !self.status_msg.is_empty() {
                ui.label(RichText::new(&self.status_msg).color(Color32::from_rgb(248, 113, 113)));
                ui.add_space(6.0);
            }

            if self.tab == Tab::Torrents {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label("Category")
                        .selected_text(&self.torrent_category)
                        .show_ui(ui, |ui| {
                            for c in ["All", "Movies", "Series", "Anime"] {
                                ui.selectable_value(&mut self.torrent_category, c.to_string(), c);
                            }
                        });
                    let r = ui.add(egui::TextEdit::singleline(&mut self.torrent_query).hint_text("Search apibay / yts.pw or paste magnet:...").desired_width(360.0));
                    if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.button("Search").clicked() {
                        self.run_torrent_search(ctx.clone());
                    }
                });
                ui.separator();
                if self.torrent_loading {
                    ui.label("Searching...");
                }
                ScrollArea::vertical().show(ui, |ui| {
                    for s in self.torrent_results.clone() {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&s.title).strong());
                                ui.label(RichText::new(format!("[{}] {} · {} seeds · {}", s.provider, s.quality, s.seeds, s.size)).small().color(Color32::LIGHT_GREEN));
                                if ui.button("Play").clicked() {
                                    self.start_playback(s.magnet.clone(), s.title.clone(), s.file.clone(), ctx.clone());
                                }
                            });
                        });
                    }
                });
            } else {
                let items_snapshot = self.items.clone();
                for it in &items_snapshot {
                    if !it.poster.is_empty() {
                        self.request_poster(&it.poster, ctx.clone());
                    }
                }
                let card_w = 165.0;
                let cols = ((ui.available_width() / (card_w + 14.0)).floor() as usize).max(1);
                ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new("poster_grid")
                        .spacing(Vec2::new(12.0, 12.0))
                        .show(ui, |ui| {
                            for (idx, item) in items_snapshot.iter().enumerate() {
                                ui.vertical(|ui| {
                                    ui.set_width(card_w);
                                    let clicked = ui.group(|ui| {
                                        let img_resp = if let Some(tex) = self.posters.get(&item.poster) {
                                            ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::new(card_w - 14.0, 224.0)).sense(egui::Sense::click()))
                                        } else {
                                            ui.add_sized(Vec2::new(card_w - 14.0, 224.0), egui::Button::new(&item.title))
                                        };
                                        ui.add_space(4.0);
                                        let t_resp = ui.add(egui::Label::new(RichText::new(&item.title).strong()).truncate().sense(egui::Sense::click()));
                                        ui.label(RichText::new(format!("{} · ★ {:.1}", item.year, item.rating)).small().color(Color32::GRAY));
                                        img_resp.clicked() || t_resp.clicked()
                                    }).inner;
                                    if clicked {
                                        self.open_detail(item.clone(), ctx.clone());
                                    }
                                });
                                if (idx + 1) % cols == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                });
            }
        });

        // Detail modal
        if let Some(sel) = self.selected_item.clone() {
            let mut keep_open = true;
            egui::Window::new(&sel.title)
                .open(&mut keep_open)
                .default_width(760.0)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.label(RichText::new(format!("{} · ★ {:.1}", sel.year, sel.rating)).color(Color32::GRAY));
                    ui.label(&sel.overview);
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        let cur_name = self
                            .players
                            .iter()
                            .find(|p| p.id == self.settings.default_player)
                            .map(|p| p.name.as_str())
                            .unwrap_or("Default Player");
                        egui::ComboBox::from_label("Player")
                            .selected_text(cur_name)
                            .show_ui(ui, |ui| {
                                for p in &self.players {
                                    if ui.selectable_value(&mut self.settings.default_player, p.id.clone(), &p.name).clicked() {
                                        save_settings(&self.settings);
                                    }
                                }
                            });

                        let bm_lbl = if self.is_bookmarked(&sel) { "Bookmarked" } else { "Bookmark" };
                        if ui.button(bm_lbl).clicked() {
                            let k = sel.key();
                            if self.is_bookmarked(&sel) {
                                self.user_state.bookmarks.retain(|x| x.key() != k);
                            } else {
                                self.user_state.bookmarks.insert(0, sel.clone());
                            }
                            save_user_state(&self.user_state);
                        }
                        let w_lbl = if self.is_watched(&sel) { "Watched" } else { "Mark Watched" };
                        if ui.button(w_lbl).clicked() {
                            let k = sel.key();
                            if self.is_watched(&sel) {
                                self.user_state.watched.retain(|x| x.key() != k);
                            } else {
                                self.user_state.watched.insert(0, sel.clone());
                            }
                            save_user_state(&self.user_state);
                        }
                    });

                    if !self.detail_episodes.is_empty() {
                        ui.separator();
                        let mut seasons: Vec<i32> = self.detail_episodes.iter().map(|e| e.season).collect();
                        seasons.sort();
                        seasons.dedup();
                        egui::ComboBox::from_label("Season")
                            .selected_text(format!("Season {}", self.detail_selected_season))
                            .show_ui(ui, |ui| {
                                for s in seasons {
                                    ui.selectable_value(&mut self.detail_selected_season, s, format!("Season {s}"));
                                }
                            });
                        ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                            for ep in self.detail_episodes.clone() {
                                if ep.season != self.detail_selected_season {
                                    continue;
                                }
                                let active = self.detail_selected_ep == Some((ep.season, ep.episode));
                                if ui.selectable_label(active, format!("E{} · {} ({})", ep.episode, ep.title, ep.released)).clicked() {
                                    self.fetch_episode_streams(sel.imdb_id.clone(), ep.season, ep.episode, sel.is_anime, ctx.clone());
                                }
                            }
                        });
                    }

                    ui.separator();
                    if self.detail_loading {
                        ui.label("Loading live streams...");
                    } else if self.detail_streams.is_empty() {
                        ui.label("No streams found yet.");
                    } else {
                        ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                            for s in self.detail_streams.clone() {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(format!("[{}]", s.quality)).strong().color(Color32::from_rgb(96, 165, 250)));
                                    ui.label(RichText::new(format!("▲ {}", s.seeds)).color(Color32::LIGHT_GREEN));
                                    ui.label(&s.size);
                                    ui.add(egui::Label::new(&s.title).truncate());
                                    if ui.button("Play").clicked() {
                                        self.start_playback(s.magnet.clone(), sel.title.clone(), s.file.clone(), ctx.clone());
                                    }
                                });
                            }
                        });
                    }
                });
            if !keep_open {
                self.selected_item = None;
            }
        }

        // Settings modal
        if self.show_settings {
            let mut keep_open = true;
            egui::Window::new("Settings")
                .open(&mut keep_open)
                .default_width(480.0)
                .show(ctx, |ui| {
                    ui.label("TMDB v3 API Key (blank = auto-detect from env / Popcorn Time)");
                    ui.text_edit_singleline(&mut self.settings.tmdb_key);
                    ui.label("Torrentio URL");
                    ui.text_edit_singleline(&mut self.settings.torrentio_base);
                    ui.label("Custom Player Executable Path (optional)");
                    ui.text_edit_singleline(&mut self.settings.custom_player_path);
                    ui.label("Temp Download Folder (blank = system temp)");
                    ui.text_edit_singleline(&mut self.settings.download_dir);
                    if ui.button("Save").clicked() {
                        save_settings(&self.settings);
                        self.players = detect_players(&self.settings);
                        if self.settings.tmdb_key.trim().is_empty() {
                            self.settings.tmdb_key = autodetect_tmdb_key();
                        }
                        self.fetch_catalog(ctx.clone());
                        self.show_settings = false;
                    }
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
            .with_inner_size([1240.0, 760.0])
            .with_min_inner_size([860.0, 520.0])
            .with_title("Popcorn Native (Rust + egui)"),
        ..Default::default()
    };
    eframe::run_native(
        "Popcorn Native (Rust + egui)",
        options,
        Box::new(|cc| Ok(Box::new(PopcornEguiApp::new(cc)))),
    )
}
