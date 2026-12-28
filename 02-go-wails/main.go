package main

import (
	"context"
	"embed"
	"encoding/json"
	"fmt"
	"io/fs"
	"log"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"time"

	"github.com/anacrolix/torrent"
	"github.com/anacrolix/torrent/storage"
	"github.com/wailsapp/wails/v2"
	"github.com/wailsapp/wails/v2/pkg/options"
	"github.com/wailsapp/wails/v2/pkg/options/assetserver"
	wailsruntime "github.com/wailsapp/wails/v2/pkg/runtime"
)

//go:embed all:ui
var uiFS embed.FS

//go:embed all:boot
var bootFS embed.FS

const appName = "Popcorn Native (Go + Wails)"

var videoExts = []string{".mkv", ".mp4", ".m4v", ".avi", ".mov", ".wmv", ".webm"}

type Settings struct {
	TmdbKey          string `json:"tmdbKey"`
	TorrentioBase    string `json:"torrentioBase"`
	DefaultPlayer    string `json:"defaultPlayer"`
	CustomPlayerPath string `json:"customPlayerPath"`
	DownloadDir      string `json:"downloadDir"`
}

type UserState struct {
	Bookmarks []any `json:"bookmarks"`
	Watched   []any `json:"watched"`
}

type StreamState struct {
	mu           sync.Mutex
	client       *torrent.Client
	activeTor    *torrent.Torrent
	activeFile   *torrent.File
	fileIdx      int
	title        string
	statusText   string
	active       bool
	activeMagnet string
	streamURL    string
	lastBytes    int64
	lastSampleAt time.Time
	lastRate     int64
	port         int
}

func dataDir() string {
	base := os.Getenv("LOCALAPPDATA")
	if base == "" {
		base, _ = os.UserHomeDir()
	}
	dir := filepath.Join(base, "PopcornNative", "go-wails")
	_ = os.MkdirAll(dir, 0o755)
	return dir
}

func autodetectTmdbKey() string {
	if k := strings.TrimSpace(os.Getenv("TMDB_API_KEY")); k != "" {
		return k
	}
	local := os.Getenv("LOCALAPPDATA")
	if local == "" {
		return ""
	}
	p := filepath.Join(local, "Popcorn-Time", "src", "app", "settings.js")
	b, err := os.ReadFile(p)
	if err != nil {
		return ""
	}
	re := regexp.MustCompile(`tmdb\s*:\s*\{[^}]*api_key\s*:\s*['"]([a-fA-F0-9]{16,64})['"]`)
	m := re.FindSubmatch(b)
	if len(m) > 1 {
		return string(m[1])
	}
	return ""
}

func loadSettings() Settings {
	s := Settings{
		TorrentioBase: "https://torrentio.strem.fun/",
		DefaultPlayer: "internal",
	}
	p := filepath.Join(dataDir(), "settings.json")
	if b, err := os.ReadFile(p); err == nil {
		_ = json.Unmarshal(b, &s)
	}
	if s.TorrentioBase == "" {
		s.TorrentioBase = "https://torrentio.strem.fun/"
	}
	if s.DefaultPlayer == "" {
		s.DefaultPlayer = "internal"
	}
	if s.TmdbKey == "" {
		s.TmdbKey = autodetectTmdbKey()
	}
	return s
}

func saveSettings(s Settings) error {
	b, err := json.MarshalIndent(s, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(filepath.Join(dataDir(), "settings.json"), b, 0o644)
}

func loadUserState() UserState {
	st := UserState{Bookmarks: []any{}, Watched: []any{}}
	p := filepath.Join(dataDir(), "state.json")
	if b, err := os.ReadFile(p); err == nil {
		_ = json.Unmarshal(b, &st)
	}
	if st.Bookmarks == nil {
		st.Bookmarks = []any{}
	}
	if st.Watched == nil {
		st.Watched = []any{}
	}
	return st
}

func saveUserState(st UserState) error {
	b, err := json.MarshalIndent(st, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(filepath.Join(dataDir(), "state.json"), b, 0o644)
}

func (ss *StreamState) ensureClient(downloadDir string) (*torrent.Client, error) {
	if ss.client != nil {
		return ss.client, nil
	}
	dir := strings.TrimSpace(downloadDir)
	if dir == "" {
		dir = filepath.Join(os.TempDir(), "PopcornNativeGoStream")
	}
	_ = os.MkdirAll(dir, 0o755)
	cfg := torrent.NewDefaultClientConfig()
	cfg.DefaultStorage = storage.NewFileByInfoHash(dir)
	cfg.DataDir = dir
	cfg.ListenPort = 0
	cfg.NoUpload = false
	cfg.Seed = false
	cl, err := torrent.NewClient(cfg)
	if err != nil {
		return nil, err
	}
	ss.client = cl
	return cl, nil
}

func (ss *StreamState) stop() {
	ss.mu.Lock()
	defer ss.mu.Unlock()
	if ss.activeTor != nil {
		ss.activeTor.Drop()
	}
	ss.activeTor = nil
	ss.activeFile = nil
	ss.active = false
	ss.activeMagnet = ""
	ss.streamURL = ""
	ss.statusText = "Stopped"
	ss.lastBytes = 0
	ss.lastRate = 0
}

func isVideo(name string) bool {
	low := strings.ToLower(name)
	for _, ext := range videoExts {
		if strings.HasSuffix(low, ext) {
			return true
		}
	}
	return false
}

func (ss *StreamState) start(magnet, title, preferredFile, downloadDir string) (string, string, error) {
	ss.stop()
	ss.mu.Lock()
	cl, err := ss.ensureClient(downloadDir)
	if err != nil {
		ss.mu.Unlock()
		return "", "", err
	}
	t, err := cl.AddMagnet(magnet)
	if err != nil {
		ss.mu.Unlock()
		return "", "", err
	}
	ss.activeTor = t
	ss.title = title
	ss.active = true
	ss.statusText = "Fetching metadata..."
	ss.lastSampleAt = time.Now()
	ss.lastBytes = 0
	ss.mu.Unlock()

	ctx, cancel := context.WithTimeout(context.Background(), 45*time.Second)
	defer cancel()
	select {
	case <-t.GotInfo():
	case <-ctx.Done():
		ss.stop()
		return "", "", fmt.Errorf("timed out waiting for torrent metadata")
	}

	files := t.Files()
	if len(files) == 0 {
		ss.stop()
		return "", "", fmt.Errorf("torrent contains no files")
	}
	chosenIdx := 0
	chosen := files[0]
	var bestLen int64 = -1
	prefNorm := strings.ToLower(strings.ReplaceAll(preferredFile, `\`, `/`))
	for i, f := range files {
		dp := strings.ReplaceAll(f.DisplayPath(), `\`, `/`)
		if prefNorm != "" && strings.HasSuffix(strings.ToLower(dp), prefNorm) {
			chosen = f
			chosenIdx = i
			bestLen = f.Length()
			break
		}
		if isVideo(dp) && f.Length() > bestLen {
			chosen = f
			chosenIdx = i
			bestLen = f.Length()
		}
	}
	if bestLen < 0 {
		for i, f := range files {
			if f.Length() > bestLen {
				chosen = f
				chosenIdx = i
				bestLen = f.Length()
			}
		}
	}

	chosen.SetPriority(torrent.PiecePriorityNormal)
	chosen.Download()

	ss.mu.Lock()
	ss.activeFile = chosen
	ss.fileIdx = chosenIdx
	ss.statusText = "Buffering..."
	port := ss.port
	ss.mu.Unlock()

	baseName := filepath.Base(chosen.DisplayPath())
	streamURL := fmt.Sprintf("http://127.0.0.1:%d/stream/%d/%s", port, chosenIdx, url.PathEscape(baseName))
	ss.mu.Lock()
	ss.activeMagnet = magnet
	ss.streamURL = streamURL
	ss.mu.Unlock()
	return streamURL, baseName, nil
}

func (ss *StreamState) status() map[string]any {
	ss.mu.Lock()
	defer ss.mu.Unlock()
	if !ss.active || ss.activeTor == nil || ss.activeFile == nil {
		return map[string]any{"active": false, "status": "Idle", "progress": 0, "downloadRate": 0, "peers": 0}
	}
	completed := ss.activeFile.BytesCompleted()
	total := ss.activeFile.Length()
	pct := 0.0
	if total > 0 {
		pct = float64(completed) * 100.0 / float64(total)
	}
	now := time.Now()
	dt := now.Sub(ss.lastSampleAt).Seconds()
	if dt >= 0.4 {
		delta := completed - ss.lastBytes
		if delta < 0 {
			delta = 0
		}
		ss.lastRate = int64(float64(delta) / dt)
		ss.lastBytes = completed
		ss.lastSampleAt = now
	}
	stats := ss.activeTor.Stats()
	st := ss.statusText
	if pct > 2 {
		st = "Streaming"
	}
	return map[string]any{
		"active":       true,
		"status":       st,
		"progress":     pct,
		"downloadRate": ss.lastRate,
		"peers":        stats.ActivePeers,
		"seeds":        stats.ConnectedSeeders,
		"title":        ss.title,
	}
}

func writeJSON(w http.ResponseWriter, code int, v any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(code)
	_ = json.NewEncoder(w).Encode(v)
}

func startLocalServer(ss *StreamState) (int, error) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 0, err
	}
	port := ln.Addr().(*net.TCPAddr).Port
	ss.mu.Lock()
	ss.port = port
	ss.mu.Unlock()

	sub, err := fs.Sub(uiFS, "ui")
	if err != nil {
		return 0, err
	}
	staticServer := http.FileServer(http.FS(sub))

	mux := http.NewServeMux()
	mux.HandleFunc("/api/health", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, 200, map[string]any{"ok": true, "appName": appName, "engine": "anacrolix/torrent"})
	})
	mux.HandleFunc("/api/settings", func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost {
			var s Settings
			if err := json.NewDecoder(r.Body).Decode(&s); err != nil {
				writeJSON(w, 400, map[string]any{"error": err.Error()})
				return
			}
			_ = saveSettings(s)
			writeJSON(w, 200, loadSettings())
			return
		}
		writeJSON(w, 200, loadSettings())
	})
	mux.HandleFunc("/api/players", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, 200, map[string]any{"players": detectPlayers(loadSettings())})
	})
	mux.HandleFunc("/api/state", func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost {
			var st UserState
			if err := json.NewDecoder(r.Body).Decode(&st); err != nil {
				writeJSON(w, 400, map[string]any{"error": err.Error()})
				return
			}
			_ = saveUserState(st)
			writeJSON(w, 200, st)
			return
		}
		writeJSON(w, 200, loadUserState())
	})
	mux.HandleFunc("/api/stream-status", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, 200, ss.status())
	})
	mux.HandleFunc("/api/stop", func(w http.ResponseWriter, r *http.Request) {
		ss.stop()
		writeJSON(w, 200, map[string]any{"ok": true})
	})
	mux.HandleFunc("/api/play", func(w http.ResponseWriter, r *http.Request) {
		var req struct {
			Magnet        string `json:"magnet"`
			Title         string `json:"title"`
			PreferredFile string `json:"preferredFile"`
			Player        string `json:"player"`
		}
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			writeJSON(w, 400, map[string]any{"error": err.Error()})
			return
		}
		if req.Magnet == "" {
			writeJSON(w, 400, map[string]any{"error": "missing magnet"})
			return
		}
		if req.Player == "" {
			req.Player = "internal"
		}
		s := loadSettings()
		if req.Player != "internal" {
			ss.mu.Lock()
			reuse := ss.active && ss.activeFile != nil && ss.activeMagnet == req.Magnet && ss.streamURL != ""
			existingURL := ss.streamURL
			existingFile := ""
			if reuse {
				existingFile = filepath.Base(ss.activeFile.DisplayPath())
			}
			ss.mu.Unlock()
			if reuse {
				if !launchExternalPlayer(req.Player, existingURL, req.Title, s) {
					writeJSON(w, 400, map[string]any{"error": "player not found: " + req.Player})
					return
				}
				writeJSON(w, 200, map[string]any{"ok": true, "streamUrl": existingURL, "fileName": existingFile, "player": req.Player})
				return
			}
		}
		streamURL, fileName, err := ss.start(req.Magnet, req.Title, req.PreferredFile, s.DownloadDir)
		if err != nil {
			writeJSON(w, 500, map[string]any{"error": err.Error()})
			return
		}
		if req.Player != "internal" {
			if !launchExternalPlayer(req.Player, streamURL, req.Title, s) {
				writeJSON(w, 400, map[string]any{"error": "player not found: " + req.Player})
				return
			}
		}
		writeJSON(w, 200, map[string]any{"ok": true, "streamUrl": streamURL, "fileName": fileName, "player": req.Player})
	})
	mux.HandleFunc("/stream/", func(w http.ResponseWriter, r *http.Request) {
		ss.mu.Lock()
		f := ss.activeFile
		ss.mu.Unlock()
		if f == nil {
			http.Error(w, "no active stream", http.StatusNotFound)
			return
		}
		rd := f.NewReader()
		defer rd.Close()
		done := make(chan struct{})
		defer close(done)
		go func() {
			select {
			case <-r.Context().Done():
				_ = rd.Close()
			case <-done:
			}
		}()
		rd.SetResponsive()
		if strings.HasSuffix(strings.ToLower(f.DisplayPath()), ".mkv") {
			w.Header().Set("Content-Type", "video/x-matroska")
		}
		http.ServeContent(w, r, filepath.Base(f.DisplayPath()), time.Time{}, rd)
	})
	mux.Handle("/", staticServer)

	go func() {
		_ = http.Serve(ln, mux)
	}()
	return port, nil
}

func main() {
	// Avoid Windows WPAD proxy auto-detection stalling WebView2 on 127.0.0.1
	if os.Getenv("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS") == "" {
		_ = os.Setenv("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "--no-proxy-server")
	}
	ss := &StreamState{}
	port, err := startLocalServer(ss)
	if err != nil {
		log.Fatal(err)
	}
	targetURL := fmt.Sprintf("http://127.0.0.1:%d/", port)

	bootSub, err := fs.Sub(bootFS, "boot")
	if err != nil {
		log.Fatal(err)
	}

	err = wails.Run(&options.App{
		Title:            appName,
		Width:            1280,
		Height:           780,
		MinWidth:         900,
		MinHeight:        560,
		BackgroundColour: &options.RGBA{R: 15, G: 17, B: 23, A: 255},
		AssetServer: &assetserver.Options{
			Assets: bootSub,
		},
		OnDomReady: func(ctx context.Context) {
			wailsruntime.WindowExecJS(ctx, fmt.Sprintf("if (!location.href.startsWith(%q)) { window.location.replace(%q); }", targetURL, targetURL))
		},
		OnShutdown: func(ctx context.Context) {
			ss.stop()
			ss.mu.Lock()
			if ss.client != nil {
				ss.client.Close()
			}
			ss.mu.Unlock()
		},
	})
	if err != nil {
		log.Fatal(err)
	}
}
