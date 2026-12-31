#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, CornerRadius, Stroke, Vec2};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[derive(Clone, Copy)]
struct ClassicTheme {
    name: &'static str,
    bg: Color32,
    card: Color32,
    fg: Color32,
    accent: Color32,
    btn: Color32,
    btn_fg: Color32,
    mp3: Color32,
    field_fg: Color32,
}

const THEMES: &[ClassicTheme] = &[
    ClassicTheme { name: "01. Windows 95 / 98 Classic", bg: Color32::from_rgb(192,192,192), card: Color32::WHITE, fg: Color32::BLACK, accent: Color32::from_rgb(0,0,128), btn: Color32::from_rgb(0,0,128), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(128,0,128), field_fg: Color32::BLACK },
    ClassicTheme { name: "02. Windows XP Luna Blue",    bg: Color32::from_rgb(236,233,216), card: Color32::WHITE, fg: Color32::BLACK, accent: Color32::from_rgb(0,84,227), btn: Color32::from_rgb(60,154,46), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(217,107,0), field_fg: Color32::BLACK },
    ClassicTheme { name: "03. Windows 7 Aero",          bg: Color32::from_rgb(217,228,241), card: Color32::WHITE, fg: Color32::from_rgb(15,23,42), accent: Color32::from_rgb(0,90,158), btn: Color32::from_rgb(30,115,190), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(109,40,217), field_fg: Color32::from_rgb(15,23,42) },
    ClassicTheme { name: "04. Windows 3.1 Classic",     bg: Color32::from_rgb(192,192,192), card: Color32::WHITE, fg: Color32::BLACK, accent: Color32::from_rgb(0,0,168), btn: Color32::from_rgb(0,0,168), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(128,0,0), field_fg: Color32::BLACK },
    ClassicTheme { name: "05. Mac OS 9 Platinum",       bg: Color32::from_rgb(221,221,221), card: Color32::WHITE, fg: Color32::from_rgb(17,17,17), accent: Color32::from_rgb(51,51,153), btn: Color32::from_rgb(51,51,153), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(107,70,193), field_fg: Color32::from_rgb(17,17,17) },
    ClassicTheme { name: "06. Mac OS X 10.0 Aqua",      bg: Color32::from_rgb(232,234,237), card: Color32::WHITE, fg: Color32::from_rgb(29,29,31), accent: Color32::from_rgb(0,102,204), btn: Color32::from_rgb(0,122,255), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(88,86,214), field_fg: Color32::from_rgb(29,29,31) },
    ClassicTheme { name: "07. NeXTSTEP Workstation",    bg: Color32::from_rgb(85,85,85),    card: Color32::from_rgb(43,43,43), fg: Color32::WHITE, accent: Color32::WHITE, btn: Color32::from_rgb(51,51,51), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(31,31,31), field_fg: Color32::WHITE },
    ClassicTheme { name: "08. BeOS R5 Desktop",         bg: Color32::from_rgb(216,216,216), card: Color32::WHITE, fg: Color32::from_rgb(17,17,17), accent: Color32::from_rgb(43,101,236), btn: Color32::from_rgb(229,169,26), btn_fg: Color32::BLACK, mp3: Color32::from_rgb(180,83,9), field_fg: Color32::from_rgb(17,17,17) },
    ClassicTheme { name: "09. Amiga Workbench 1.3",     bg: Color32::from_rgb(0,85,170),    card: Color32::from_rgb(0,59,122), fg: Color32::WHITE, accent: Color32::from_rgb(255,136,0), btn: Color32::from_rgb(255,136,0), btn_fg: Color32::BLACK, mp3: Color32::from_rgb(255,170,51), field_fg: Color32::WHITE },
    ClassicTheme { name: "10. Commodore 64 BASIC",      bg: Color32::from_rgb(124,112,218), card: Color32::from_rgb(62,49,162), fg: Color32::WHITE, accent: Color32::WHITE, btn: Color32::from_rgb(62,49,162), btn_fg: Color32::from_rgb(165,159,255), mp3: Color32::from_rgb(91,78,196), field_fg: Color32::from_rgb(165,159,255) },
    ClassicTheme { name: "11. Steam Classic 2003",      bg: Color32::from_rgb(76,88,68),    card: Color32::from_rgb(62,70,55), fg: Color32::from_rgb(216,222,211), accent: Color32::from_rgb(196,181,80), btn: Color32::from_rgb(90,106,80), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(140,127,50), field_fg: Color32::WHITE },
    ClassicTheme { name: "12. Ubuntu 8.04 Human",       bg: Color32::from_rgb(237,233,227), card: Color32::WHITE, fg: Color32::from_rgb(44,35,30), accent: Color32::from_rgb(221,72,20), btn: Color32::from_rgb(221,72,20), btn_fg: Color32::WHITE, mp3: Color32::from_rgb(179,58,16), field_fg: Color32::from_rgb(44,35,30) },
];

const DAILY_CHECK_SECS: u64 = 86_400;

fn app_data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("ytdlp-studio");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn app_bin_dir() -> PathBuf {
    let dir = app_data_dir().join("bin");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn last_update_file() -> PathBuf {
    app_data_dir().join("last_update_check.txt")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn should_auto_update() -> bool {
    if !find_tool("yt-dlp").exists() {
        return true;
    }
    let Ok(raw) = std::fs::read_to_string(last_update_file()) else {
        return true;
    };
    let Ok(last_ts) = raw.trim().parse::<u64>() else {
        return true;
    };
    now_unix_secs().saturating_sub(last_ts) >= DAILY_CHECK_SECS
}

fn record_update_timestamp() {
    let _ = std::fs::write(last_update_file(), now_unix_secs().to_string());
}

fn find_tool(name: &str) -> PathBuf {
    let exe_name = if cfg!(target_os = "windows") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let local_bin = app_bin_dir().join(&exe_name);
    if local_bin.exists() {
        return local_bin;
    }
    if let Ok(cur) = std::env::current_exe() {
        if let Some(p) = cur.parent() {
            let beside = p.join(&exe_name);
            if beside.exists() {
                return beside;
            }
        }
    }
    PathBuf::from(exe_name)
}

fn default_downloads_dir() -> String {
    let cfg = app_data_dir().join("save_dir.txt");
    if let Ok(saved) = std::fs::read_to_string(&cfg) {
        let t = saved.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(up) = std::env::var("USERPROFILE") {
        return PathBuf::from(up).join("Downloads").to_string_lossy().into_owned();
    }
    if let Ok(h) = std::env::var("HOME") {
        return PathBuf::from(h).join("Downloads").to_string_lossy().into_owned();
    }
    "Downloads".into()
}

fn portable_downloads_dir() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("Downloads").to_string_lossy().into_owned();
        }
    }
    "Downloads".into()
}

fn expand_save_dir(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return default_downloads_dir();
    }
    if let Ok(up) = std::env::var("USERPROFILE") {
        return trimmed.replace("%USERPROFILE%", &up);
    }
    trimmed.to_string()
}

fn extract_exe_from_zip(zip_bytes: &[u8], targets: &[&str], out_dir: &std::path::Path) -> Result<usize, String> {
    let cursor = std::io::Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(cursor).map_err(|e| e.to_string())?;
    let mut count = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().rsplit('/').next().unwrap_or(entry.name()).to_string();
        if targets.iter().any(|t| name.eq_ignore_ascii_case(t)) {
            let dst = out_dir.join(&name);
            let mut out_f = std::fs::File::create(&dst).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out_f).map_err(|e| e.to_string())?;
            count += 1;
        }
    }
    Ok(count)
}

fn spawn_component_update(
    busy: Arc<Mutex<bool>>,
    progress: Arc<Mutex<f32>>,
    status: Arc<Mutex<String>>,
    is_auto: bool,
) {
    *busy.lock().unwrap() = true;
    *progress.lock().unwrap() = 0.08;
    let prefix = if is_auto { "Daily auto-check: " } else { "" };
    *status.lock().unwrap() = format!("{prefix}Step 1/3: Downloading yt-dlp.exe into app bin folder...");

    std::thread::spawn(move || {
        let bin_dir = app_bin_dir();
        let agent = ureq::AgentBuilder::new().redirects(8).build();

        let fetch_bytes = |url: &str| -> Result<Vec<u8>, String> {
            let resp = agent
                .get(url)
                .set("User-Agent", "yt-dlp-Studio")
                .call()
                .map_err(|e| e.to_string())?;
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf).map_err(|e| e.to_string())?;
            Ok(buf)
        };

        let ytdlp_url = concat!("https://github.com", "/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe");
        match fetch_bytes(ytdlp_url) {
            Ok(bytes) if !bytes.is_empty() => {
                let _ = std::fs::write(bin_dir.join("yt-dlp.exe"), &bytes);
            }
            Ok(_) => {
                *status.lock().unwrap() = "Empty response downloading yt-dlp.exe".into();
                *busy.lock().unwrap() = false;
                return;
            }
            Err(e) => {
                *status.lock().unwrap() = format!("Failed to download yt-dlp.exe: {e}");
                *busy.lock().unwrap() = false;
                return;
            }
        }

        *progress.lock().unwrap() = 0.35;
        *status.lock().unwrap() = format!("{prefix}Step 2/3: Downloading ffmpeg.exe & ffprobe.exe (~90 MB)...");
        let ffmpeg_url = concat!("https://github.com", "/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip");
        match fetch_bytes(ffmpeg_url) {
            Ok(zbytes) => {
                if let Err(e) = extract_exe_from_zip(&zbytes, &["ffmpeg.exe", "ffprobe.exe"], &bin_dir) {
                    *status.lock().unwrap() = format!("FFmpeg extract error: {e}");
                    *busy.lock().unwrap() = false;
                    return;
                }
            }
            Err(e) => {
                *status.lock().unwrap() = format!("Failed to download FFmpeg: {e}");
                *busy.lock().unwrap() = false;
                return;
            }
        }

        *progress.lock().unwrap() = 0.78;
        *status.lock().unwrap() = format!("{prefix}Step 3/3: Downloading deno.exe (YouTube JS solver)...");
        let deno_url = concat!("https://github.com", "/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip");
        match fetch_bytes(deno_url) {
            Ok(zbytes) => {
                if let Err(e) = extract_exe_from_zip(&zbytes, &["deno.exe"], &bin_dir) {
                    *status.lock().unwrap() = format!("Deno extract error: {e}");
                    *busy.lock().unwrap() = false;
                    return;
                }
            }
            Err(e) => {
                *status.lock().unwrap() = format!("Failed to download Deno: {e}");
                *busy.lock().unwrap() = false;
                return;
            }
        }

        record_update_timestamp();
        *progress.lock().unwrap() = 1.0;
        *status.lock().unwrap() = format!("All tools up to date in {}", bin_dir.display());
        *busy.lock().unwrap() = false;
    });
}

struct StudioApp {
    urls_text: String,
    mp3_mode: bool,
    theme_idx: usize,
    preset_idx: usize,
    res_idx: usize,
    codec_idx: usize,
    cont_idx: usize,
    vr_idx: usize,
    pl_idx: usize,
    pl_range: String,
    eng_subs: bool,
    skip_sponsors: bool,
    sb_idx: usize,
    cookie_idx: usize,
    save_dir: String,
    busy: Arc<Mutex<bool>>,
    progress: Arc<Mutex<f32>>,
    status: Arc<Mutex<String>>,
}

impl Default for StudioApp {
    fn default() -> Self {
        let busy = Arc::new(Mutex::new(false));
        let progress = Arc::new(Mutex::new(0.0));
        let status = Arc::new(Mutex::new(
            "Ready — 360p AV1+Opus Video • Auto-checks component updates daily".into(),
        ));

        if should_auto_update() {
            let b = busy.clone();
            let p = progress.clone();
            let s = status.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                if !*b.lock().unwrap() {
                    spawn_component_update(b, p, s, true);
                }
            });
        }

        Self {
            urls_text: String::new(),
            mp3_mode: false,
            theme_idx: 0,
            preset_idx: 1,
            res_idx: 1,
            codec_idx: 0,
            cont_idx: 0,
            vr_idx: 0,
            pl_idx: 0,
            pl_range: String::new(),
            eng_subs: true,
            skip_sponsors: true,
            sb_idx: 0,
            cookie_idx: 0,
            save_dir: default_downloads_dir(),
            busy,
            progress,
            status,
        }
    }
}

impl StudioApp {
    fn apply_preset(&mut self, idx: usize) {
        self.preset_idx = idx;
        match idx {
            0 => { self.res_idx = 0; self.codec_idx = 0; self.cont_idx = 0; self.vr_idx = 0; self.mp3_mode = false; }
            1 => { self.res_idx = 1; self.codec_idx = 0; self.cont_idx = 0; self.vr_idx = 0; self.mp3_mode = false; }
            2 => { self.res_idx = 2; self.codec_idx = 0; self.cont_idx = 0; self.vr_idx = 0; self.mp3_mode = false; }
            3 => { self.res_idx = 7; self.codec_idx = 4; self.cont_idx = 3; self.vr_idx = 0; self.mp3_mode = true; }
            4 => { self.res_idx = 7; self.codec_idx = 5; self.cont_idx = 4; self.vr_idx = 0; self.mp3_mode = false; }
            5 => { self.res_idx = 5; self.codec_idx = 2; self.cont_idx = 1; self.vr_idx = 1; self.mp3_mode = false; }
            6 => { self.res_idx = 5; self.codec_idx = 2; self.cont_idx = 1; self.vr_idx = 3; self.mp3_mode = false; }
            7 => { self.res_idx = 5; self.codec_idx = 2; self.cont_idx = 1; self.vr_idx = 4; self.mp3_mode = false; }
            _ => {}
        }
    }

    fn paste_from_clipboard(&mut self, append_newline: bool) {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            if let Ok(txt) = cb.get_text() {
                let t = txt.trim();
                if !t.is_empty() {
                    if append_newline && !self.urls_text.trim().is_empty() && !self.urls_text.ends_with('\n') {
                        self.urls_text.push('\n');
                    }
                    self.urls_text.push_str(t);
                }
            }
        }
    }

    fn copy_to_clipboard(&self) {
        if !self.urls_text.is_empty() {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                let _ = cb.set_text(self.urls_text.clone());
            }
        }
    }

    fn start_download(&self) {
        let urls: Vec<String> = self
            .urls_text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if urls.is_empty() {
            *self.status.lock().unwrap() = "Paste at least one video or playlist URL first.".into();
            return;
        }
        *self.busy.lock().unwrap() = true;
        *self.progress.lock().unwrap() = 0.0;

        let (ytdlp_bin, ffmpeg_bin, deno_bin) = (find_tool("yt-dlp"), find_tool("ffmpeg"), find_tool("deno"));
        let save_dir = expand_save_dir(&self.save_dir);
        let (res_idx, codec_idx, cont_idx, vr_idx) = (self.res_idx, self.codec_idx, self.cont_idx, self.vr_idx);
        let (pl_idx, pl_range, eng_subs, skip_sponsors, sb_idx, cookie_idx, mp3_mode) = (
            self.pl_idx,
            self.pl_range.clone(),
            self.eng_subs,
            self.skip_sponsors,
            self.sb_idx,
            self.cookie_idx,
            self.mp3_mode,
        );
        let (busy, progress, status) = (self.busy.clone(), self.progress.clone(), self.status.clone());

        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&save_dir);
            let total = urls.len();
            for (i, url) in urls.iter().enumerate() {
                let prefix = format!("[{}/{}] ", i + 1, total);
                *status.lock().unwrap() = format!("{prefix}Starting yt-dlp...");
                let mut cmd = Command::new(&ytdlp_bin);
                #[cfg(target_os = "windows")]
                cmd.creation_flags(0x08000000);
                cmd.arg("--newline")
                    .arg("--ignore-errors")
                    .arg("--remote-components")
                    .arg("ejs:github");
                if ffmpeg_bin.exists() {
                    cmd.arg("--ffmpeg-location").arg(&ffmpeg_bin);
                }
                if deno_bin.exists() {
                    cmd.arg("--js-runtimes")
                        .arg(format!("deno:{}", deno_bin.display()));
                }

                let suffix = match vr_idx {
                    1 => "_3D_SBS",
                    2 => "_3D_TB",
                    3 => "_180_SBS",
                    4 => "_360_TB",
                    _ => "",
                };
                let out_tmpl = if pl_idx == 0 {
                    cmd.arg("--no-playlist");
                    PathBuf::from(&save_dir).join(format!("%(title)s{suffix}.%(ext)s"))
                } else {
                    cmd.arg("--yes-playlist")
                        .arg("--download-archive")
                        .arg(app_data_dir().join("archive.txt"));
                    if pl_idx == 2 && !pl_range.trim().is_empty() {
                        cmd.arg("--playlist-items").arg(pl_range.trim());
                    }
                    PathBuf::from(&save_dir)
                        .join("%(playlist_title|Playlist)s")
                        .join(format!("%(playlist_index)02d - %(title)s{suffix}.%(ext)s"))
                };
                cmd.arg("-o").arg(out_tmpl);

                if mp3_mode || res_idx == 7 || codec_idx >= 4 || cont_idx >= 3 {
                    cmd.arg("-f")
                        .arg("ba/b")
                        .arg("-x")
                        .arg("--audio-format")
                        .arg(if codec_idx == 5 || cont_idx == 4 { "opus" } else { "mp3" })
                        .arg("--audio-quality")
                        .arg("0");
                } else {
                    let (fmt, r_sort) = match res_idx {
                        0 => ("bv*[height<=240]+ba/b[height<=240] / wv*+ba/w", "res:240"),
                        1 => ("bv*[height<=360]+ba/b[height<=360] / wv*+ba/w", "res:360"),
                        2 => ("bv*[height<=480]+ba/b[height<=480] / wv*+ba/w", "res:480"),
                        3 => ("bv*[height<=720]+ba/b[height<=720] / wv*+ba/w", "res:720"),
                        4 => ("bv*[height<=1080]+ba/b[height<=1080] / b", "res:1080"),
                        5 => ("bv*[height<=2160]+ba/b[height<=2160] / bv*+ba/b", "res:2160"),
                        _ => ("bv*+ba/b", ""),
                    };
                    let c_sort = match codec_idx {
                        0 => "vcodec:av01,acodec:opus",
                        1 => "vcodec:vp9,acodec:opus",
                        2 => "vcodec:h264,acodec:m4a,ext:mp4:m4a",
                        _ => "vcodec:h265,acodec:m4a,ext:mp4:m4a",
                    };
                    let sort_arg = if r_sort.is_empty() {
                        c_sort.to_string()
                    } else {
                        format!("{c_sort},{r_sort}")
                    };
                    let cont = match cont_idx {
                        1 => "mp4",
                        2 => "webm",
                        _ => "mkv",
                    };
                    cmd.arg("-f")
                        .arg(fmt)
                        .arg("-S")
                        .arg(sort_arg)
                        .arg("--merge-output-format")
                        .arg(cont);
                    if eng_subs {
                        cmd.arg("--write-subs")
                            .arg("--write-auto-subs")
                            .arg("--sub-langs")
                            .arg("en.*,en,-live_chat")
                            .arg("--convert-subs")
                            .arg("srt");
                        if cont == "mkv" || cont == "mp4" {
                            cmd.arg("--embed-subs").arg("--no-keep-subs");
                        }
                    }
                }
                if skip_sponsors {
                    let cats = match sb_idx {
                        1 => "sponsor,selfpromo,interaction,intro,outro,preview,music_offtopic",
                        2 => "sponsor",
                        _ => "sponsor,selfpromo",
                    };
                    cmd.arg("--sponsorblock-remove").arg(cats);
                }
                match cookie_idx {
                    1 => { cmd.arg("--cookies-from-browser").arg("firefox"); }
                    2 => { cmd.arg("--cookies-from-browser").arg("edge"); }
                    3 => { cmd.arg("--cookies-from-browser").arg("chrome"); }
                    4 => { cmd.arg("--cookies-from-browser").arg("brave"); }
                    _ => {}
                }
                cmd.arg(url).stdout(Stdio::piped()).stderr(Stdio::piped());
                match cmd.spawn() {
                    Ok(mut child) => {
                        if let Some(out) = child.stdout.take() {
                            for line in BufReader::new(out).lines().flatten() {
                                if let Some(pct_pos) = line.find('%') {
                                    let num: String = line[..pct_pos]
                                        .chars()
                                        .rev()
                                        .take_while(|c| c.is_ascii_digit() || *c == '.')
                                        .collect::<String>()
                                        .chars()
                                        .rev()
                                        .collect();
                                    if let Ok(p) = num.parse::<f32>() {
                                        *progress.lock().unwrap() = (p / 100.0).clamp(0.0, 1.0);
                                    }
                                }
                                *status.lock().unwrap() =
                                    format!("{prefix}{}", line.chars().take(85).collect::<String>());
                            }
                        }
                        let _ = child.wait();
                    }
                    Err(e) => {
                        *status.lock().unwrap() =
                            format!("Could not launch yt-dlp ({e}) — click Update Components first.");
                        *busy.lock().unwrap() = false;
                        return;
                    }
                }
            }
            *progress.lock().unwrap() = 1.0;
            *status.lock().unwrap() = format!("Complete! Saved to {save_dir}");
            *busy.lock().unwrap() = false;
        });
    }

    fn run_update(&self) {
        spawn_component_update(
            self.busy.clone(),
            self.progress.clone(),
            self.status.clone(),
            false,
        );
    }
}

impl eframe::App for StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let th = THEMES[self.theme_idx % THEMES.len()];
        let mut visuals = egui::Visuals::light();
        visuals.panel_fill = th.bg;
        visuals.window_fill = th.bg;
        visuals.extreme_bg_color = th.card;
        visuals.selection.bg_fill = th.accent;
        visuals.selection.stroke = Stroke::new(1.0_f32, th.btn_fg);
        for w in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
        ] {
            w.bg_fill = th.card;
            w.weak_bg_fill = th.card;
            w.fg_stroke = Stroke::new(1.0_f32, th.field_fg);
            w.bg_stroke = Stroke::new(1.0_f32, th.fg);
        }
        ctx.set_visuals(visuals);

        let busy = *self.busy.lock().unwrap();
        let prog = *self.progress.lock().unwrap();
        let status_txt = self.status.lock().unwrap().clone();

        if busy {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(th.bg).inner_margin(14.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("yt-dlp Studio").size(19.0).strong().color(th.accent));
                        ui.label(
                            egui::RichText::new(
                                "240p/360p AV1+Opus / MP3 Audio • Playlists • SponsorBlock • Oculus Go/Quest 3D",
                            )
                            .size(11.0)
                            .color(th.fg),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mode_lbl = if self.mp3_mode {
                            "Mode: MP3 Audio Only"
                        } else if self.res_idx == 0 {
                            "Mode: Video (240p)"
                        } else {
                            "Mode: Video (360p)"
                        };
                        let mode_bg = if self.mp3_mode { th.mp3 } else { th.btn };
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(mode_lbl).strong().color(th.btn_fg))
                                    .fill(mode_bg)
                                    .corner_radius(CornerRadius::same(2)),
                            )
                            .clicked()
                        {
                            if !self.mp3_mode {
                                self.apply_preset(3);
                            } else {
                                self.apply_preset(1);
                            }
                        }
                        egui::ComboBox::from_id_salt("theme_combo")
                            .selected_text(egui::RichText::new(th.name).color(th.field_fg))
                            .width(195.0)
                            .show_ui(ui, |ui| {
                                for (idx, item) in THEMES.iter().enumerate() {
                                    ui.selectable_value(&mut self.theme_idx, idx, item.name);
                                }
                            });
                    });
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Video or Playlist URLs (one per line):")
                            .strong()
                            .color(th.fg),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(
                                    egui::RichText::new("Enter / Download")
                                        .strong()
                                        .color(th.btn_fg),
                                )
                                .fill(th.btn),
                            )
                            .clicked()
                        {
                            self.start_download();
                        }
                        if ui.button("Clear").clicked() {
                            self.urls_text.clear();
                        }
                        if ui.button("Copy").clicked() {
                            self.copy_to_clipboard();
                        }
                        if ui.button("Paste").clicked() {
                            self.paste_from_clipboard(true);
                        }
                    });
                });

                let urls_resp = ui.add(
                    egui::TextEdit::multiline(&mut self.urls_text)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .text_color(th.field_fg),
                );
                urls_resp.context_menu(|ui| {
                    if ui.button("Copy All URLs").clicked() {
                        self.copy_to_clipboard();
                        ui.close_menu();
                    }
                    if ui.button("Paste (New Line)").clicked() {
                        self.paste_from_clipboard(true);
                        ui.close_menu();
                    }
                    if ui.button("Paste (Append)").clicked() {
                        self.paste_from_clipboard(false);
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Clear Box").clicked() {
                        self.urls_text.clear();
                        ui.close_menu();
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Playlist Mode:").strong().color(th.accent));
                    let pl_modes = ["Single Video", "Full Playlist", "Playlist Range"];
                    egui::ComboBox::from_id_salt("pl_combo")
                        .selected_text(pl_modes[self.pl_idx])
                        .show_ui(ui, |ui| {
                            for (i, m) in pl_modes.iter().enumerate() {
                                ui.selectable_value(&mut self.pl_idx, i, *m);
                            }
                        });
                    ui.label(egui::RichText::new("Range (e.g. 1-10):").color(th.fg));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.pl_range)
                            .desired_width(90.0)
                            .text_color(th.field_fg),
                    );
                });

                ui.add_space(4.0);
                let presets = [
                    "Micro 2D — 240p AV1 + Opus (Tiny Files)",
                    "Ultra-Light 2D — 360p AV1 + Opus (Default)",
                    "Compact 2D — 480p AV1 + Opus",
                    "Audio Only — MP3 (.mp3)",
                    "Audio Only — Opus (.opus)",
                    "Oculus Go / Quest — 3D Side-by-Side (_3D_SBS.mp4)",
                    "Oculus Go / Quest — VR180 3D (_180_SBS.mp4)",
                    "Oculus Go / Quest — 360° 3D Top-Bottom (_360_TB.mp4)",
                ];
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Quick Preset:").strong().color(th.accent));
                    let mut sel = self.preset_idx;
                    egui::ComboBox::from_id_salt("preset_combo")
                        .selected_text(presets[sel])
                        .width(430.0)
                        .show_ui(ui, |ui| {
                            for (i, pr) in presets.iter().enumerate() {
                                ui.selectable_value(&mut sel, i, *pr);
                            }
                        });
                    if sel != self.preset_idx {
                        self.apply_preset(sel);
                    }
                });

                ui.add_space(4.0);
                egui::Grid::new("opts_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        let res_opts = [
                            "240p (Tiny)",
                            "360p",
                            "480p",
                            "720p",
                            "1080p",
                            "2160p (VR / 4K)",
                            "Best Available",
                            "Audio Only",
                        ];
                        let codec_opts = [
                            "AV1 + Opus (Smallest Size)",
                            "VP9 + Opus",
                            "H.264 + AAC (Oculus Go / Quest)",
                            "HEVC + AAC (Quest 2 / 3)",
                            "Audio Only (MP3)",
                            "Audio Only (Opus)",
                        ];
                        let cont_opts = ["mkv", "mp4", "webm", "mp3", "opus"];
                        let vr_opts = ["None (2D)", "_3D_SBS", "_3D_TB", "_180_SBS", "_360_TB"];

                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Resolution:").color(th.fg));
                            egui::ComboBox::from_id_salt("res_c")
                                .selected_text(res_opts[self.res_idx])
                                .width(170.0)
                                .show_ui(ui, |ui| {
                                    for (i, v) in res_opts.iter().enumerate() {
                                        ui.selectable_value(&mut self.res_idx, i, *v);
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Codecs:").color(th.fg));
                            egui::ComboBox::from_id_salt("cod_c")
                                .selected_text(codec_opts[self.codec_idx])
                                .width(210.0)
                                .show_ui(ui, |ui| {
                                    for (i, v) in codec_opts.iter().enumerate() {
                                        ui.selectable_value(&mut self.codec_idx, i, *v);
                                    }
                                });
                        });
                        ui.end_row();

                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Container:").color(th.fg));
                            egui::ComboBox::from_id_salt("cnt_c")
                                .selected_text(cont_opts[self.cont_idx])
                                .width(170.0)
                                .show_ui(ui, |ui| {
                                    for (i, v) in cont_opts.iter().enumerate() {
                                        ui.selectable_value(&mut self.cont_idx, i, *v);
                                    }
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Oculus 3D Tag:").color(th.fg));
                            egui::ComboBox::from_id_salt("vr_c")
                                .selected_text(vr_opts[self.vr_idx])
                                .width(175.0)
                                .show_ui(ui, |ui| {
                                    for (i, v) in vr_opts.iter().enumerate() {
                                        ui.selectable_value(&mut self.vr_idx, i, *v);
                                    }
                                });
                        });
                        ui.end_row();
                    });

                ui.add_space(4.0);
                ui.checkbox(
                    &mut self.eng_subs,
                    egui::RichText::new(
                        "Download English subtitles & auto-translate foreign languages to English (.srt + embedded)",
                    )
                    .color(th.fg),
                );
                ui.horizontal(|ui| {
                    ui.checkbox(
                        &mut self.skip_sponsors,
                        egui::RichText::new("Skip Sponsors (SponsorBlock):").color(th.fg),
                    );
                    let sb_opts = [
                        "Sponsors & Self-Promo (Default)",
                        "All Segments (Sponsors, Intros, Outros)",
                        "Sponsors Only",
                    ];
                    egui::ComboBox::from_id_salt("sb_c")
                        .selected_text(sb_opts[self.sb_idx])
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for (i, v) in sb_opts.iter().enumerate() {
                                ui.selectable_value(&mut self.sb_idx, i, *v);
                            }
                        });
                });

                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Browser Cookies:").color(th.fg));
                    let ck_opts = ["None", "Firefox", "Edge", "Chrome", "Brave"];
                    egui::ComboBox::from_id_salt("ck_c")
                        .selected_text(ck_opts[self.cookie_idx])
                        .width(130.0)
                        .show_ui(ui, |ui| {
                            for (i, v) in ck_opts.iter().enumerate() {
                                ui.selectable_value(&mut self.cookie_idx, i, *v);
                            }
                        });
                    if ui.button("Use Firefox Cookies").clicked() {
                        self.cookie_idx = 1;
                    }
                });

                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Save Folder:").color(th.fg));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.save_dir)
                            .desired_width(310.0)
                            .text_color(th.field_fg),
                    );
                    if ui.button("Browse").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.save_dir = p.to_string_lossy().into_owned();
                            let cfg = app_data_dir().join("save_dir.txt");
                            let _ = std::fs::write(cfg, &self.save_dir);
                        }
                    }
                    if ui.button("App Folder").clicked() {
                        self.save_dir = portable_downloads_dir();
                        let cfg = app_data_dir().join("save_dir.txt");
                        let _ = std::fs::write(cfg, &self.save_dir);
                    }
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !busy,
                            egui::Button::new(egui::RichText::new("Update Components").color(th.field_fg)),
                        )
                        .clicked()
                    {
                        self.run_update();
                    }
                    ui.add(
                        egui::ProgressBar::new(prog)
                            .desired_width(ui.available_width())
                            .show_percentage(),
                    );
                });

                ui.add_space(4.0);
                ui.label(egui::RichText::new(status_txt).size(11.5).color(th.fg));
            });
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(Vec2::new(660.0, 440.0))
            .with_min_inner_size(Vec2::new(600.0, 400.0)),
        ..Default::default()
    };
    eframe::run_native(
        "yt-dlp Studio",
        options,
        Box::new(|_cc| Ok(Box::new(StudioApp::default()))),
    )
}
