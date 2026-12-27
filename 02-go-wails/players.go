package main

import (
	"os"
	"os/exec"
	"path/filepath"
)

type PlayerInfo struct {
	ID   string `json:"id"`
	Name string `json:"name"`
	Path string `json:"path"`
}

func detectPlayers(s Settings) []PlayerInfo {
	players := []PlayerInfo{
		{ID: "internal", Name: "Internal Player (HTML5)", Path: ""},
	}
	pf := os.Getenv("ProgramFiles")
	if pf == "" {
		pf = `C:\Program Files`
	}
	pf86 := os.Getenv("ProgramFiles(x86)")
	if pf86 == "" {
		pf86 = `C:\Program Files (x86)`
	}
	local := os.Getenv("LOCALAPPDATA")

	candidates := []struct {
		id    string
		name  string
		paths []string
	}{
		{"vlc", "VLC", []string{
			filepath.Join(pf, `VideoLAN\VLC\vlc.exe`),
			filepath.Join(pf86, `VideoLAN\VLC\vlc.exe`),
		}},
		{"mpv", "mpv", []string{
			filepath.Join(pf, `mpv\mpv.exe`),
			filepath.Join(pf, `mpv-player\mpv.exe`),
			filepath.Join(local, `Programs\mpv\mpv.exe`),
		}},
		{"mpvnet", "mpv.net", []string{
			filepath.Join(pf, `mpv.net\mpvnet.exe`),
			filepath.Join(local, `Programs\mpv.net\mpvnet.exe`),
		}},
		{"mpc-hc", "MPC-HC", []string{
			filepath.Join(pf, `MPC-HC\mpc-hc64.exe`),
			filepath.Join(pf, `K-Lite Codec Pack\MPC-HC64\mpc-hc64.exe`),
			filepath.Join(pf86, `MPC-HC\mpc-hc.exe`),
		}},
		{"mpc-be", "MPC-BE", []string{
			filepath.Join(pf, `MPC-BE x64\mpc-be64.exe`),
			filepath.Join(pf86, `MPC-BE\mpc-be.exe`),
		}},
		{"potplayer", "PotPlayer", []string{
			filepath.Join(pf, `DAUM\PotPlayer\PotPlayerMini64.exe`),
		}},
	}

	for _, c := range candidates {
		found := ""
		for _, p := range c.paths {
			if p != "" {
				if st, err := os.Stat(p); err == nil && !st.IsDir() {
					found = p
					break
				}
			}
		}
		if found == "" {
			if lp, err := exec.LookPath(c.id); err == nil {
				found = lp
			}
		}
		if found != "" {
			players = append(players, PlayerInfo{ID: c.id, Name: c.name, Path: found})
		}
	}

	if s.CustomPlayerPath != "" {
		if st, err := os.Stat(s.CustomPlayerPath); err == nil && !st.IsDir() {
			players = append(players, PlayerInfo{
				ID:   "custom",
				Name: "Custom (" + filepath.Base(s.CustomPlayerPath) + ")",
				Path: s.CustomPlayerPath,
			})
		}
	}
	return players
}

func launchExternalPlayer(playerID, streamURL, title string, s Settings) bool {
	for _, p := range detectPlayers(s) {
		if p.ID == playerID && p.Path != "" {
			var args []string
			switch playerID {
			case "vlc":
				args = []string{"--no-video-title-show", "--meta-title=" + title, streamURL}
			case "mpv", "mpvnet":
				args = []string{"--force-media-title=" + title, streamURL}
			default:
				args = []string{streamURL}
			}
			cmd := exec.Command(p.Path, args...)
			_ = cmd.Start()
			return true
		}
	}
	return false
}
