#!/usr/bin/env python3
import importlib, json as _json, os, re, shutil, subprocess, sys, tempfile, threading, time, tkinter as tk, urllib.parse, urllib.request, zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from tkinter import filedialog, messagebox, ttk

_app_dir = os.path.dirname(os.path.abspath(__file__))
for _cand in ("/home/deck/Applications/yt-dlp-master", os.path.join(_app_dir, "yt-dlp-master")):
    if os.path.isdir(_cand) and _cand not in sys.path:
        sys.path.insert(0, _cand)
import yt_dlp

DAILY_CHECK_SECS = 86400
CFG_DIR = os.path.expanduser("~/.config/ytdlp-studio")
LAST_UPD_FILE = os.path.join(CFG_DIR, "last_update_check.txt")

def should_auto_update():
    try:
        with open(LAST_UPD_FILE, "r") as f:
            last_ts = float(f.read().strip())
        return (time.time() - last_ts) >= DAILY_CHECK_SECS
    except Exception:
        return True

def record_update_timestamp():
    try:
        os.makedirs(CFG_DIR, exist_ok=True)
        with open(LAST_UPD_FILE, "w") as f:
            f.write(str(int(time.time())))
    except Exception:
        pass

PRESETS = {
    "Micro 2D — 240p AV1 + Opus (Tiny Files)": ("240p", "AV1 + Opus (Smallest Size)", "mkv", "None (2D)"),
    "Ultra-Light 2D — 360p AV1 + Opus (Default)": ("360p", "AV1 + Opus (Smallest Size)", "mkv", "None (2D)"),
    "Compact 2D — 480p AV1 + Opus": ("480p", "AV1 + Opus (Smallest Size)", "mkv", "None (2D)"),
    "Native 2D — Native Resolution AV1 + Opus": ("Native (Best)", "AV1 + Opus (Smallest Size)", "mkv", "None (2D)"),
    "Audio Only — MP3 (.mp3)": ("Audio Only", "Audio Only (MP3)", "mp3", "None (2D)"),
    "Audio Only — Opus (.opus)": ("Audio Only", "Audio Only (Opus)", "opus", "None (2D)"),
    "Oculus Go / Quest — 3D Side-by-Side (_3D_SBS.mp4)": ("2160p (VR / 4K)", "H.264 + AAC (Oculus Go / Quest)", "mp4", "_3D_SBS"),
    "Oculus Go / Quest — VR180 3D (_180_SBS.mp4)": ("2160p (VR / 4K)", "H.264 + AAC (Oculus Go / Quest)", "mp4", "_180_SBS"),
    "Oculus Go / Quest — 360° 3D Top-Bottom (_360_TB.mp4)": ("2160p (VR / 4K)", "H.264 + AAC (Oculus Go / Quest)", "mp4", "_360_TB"),
}

RES_CHOICES = ["240p", "360p", "480p", "720p", "1080p", "2160p (VR / 4K)", "Native (Best)", "Audio Only"]
CODEC_CHOICES = ["AV1 + Opus (Smallest Size)", "VP9 + Opus", "H.264 + AAC (Oculus Go / Quest)", "HEVC + AAC (Quest 2 / 3)", "Audio Only (MP3)", "Audio Only (Opus)"]
CONTAINER_CHOICES = ["mkv", "mp4", "webm", "mp3", "opus"]
VR_TAG_CHOICES = ["None (2D)", "_3D_SBS", "_3D_TB", "_180_SBS", "_360_TB"]
SB_MODES = {
    "Sponsors & Self-Promo (Default)": ["sponsor", "selfpromo"],
    "All Segments (Sponsors, Intros, Outros, Reminders)": ["sponsor", "selfpromo", "interaction", "intro", "outro", "preview", "music_offtopic"],
    "Sponsors Only": ["sponsor"],
}

def resolve_firefox_profile():
    for base in (
        os.path.expanduser("~/.var/app/org.mozilla.firefox/.mozilla/firefox"),
        os.path.expanduser("~/.mozilla/firefox"),
    ):
        if os.path.isdir(base):
            return base
    return None

def build_ytdlp_opts(out_dir, res_choice, codec_choice, container, vr_tag, browser_choice, eng_subs, sb_enabled, sb_mode, pl_mode, pl_items, progress_cb, referer=None):
    res_map = {
        "240p": ("bv*[height<=240]+ba/b[height<=240] / wv*+ba/w", "res:240"),
        "360p": ("bv*[height<=360]+ba/b[height<=360] / wv*+ba/w", "res:360"),
        "480p": ("bv*[height<=480]+ba/b[height<=480] / wv*+ba/w", "res:480"),
        "720p": ("bv*[height<=720]+ba/b[height<=720] / wv*+ba/w", "res:720"),
        "1080p": ("bv*[height<=1080]+ba/b[height<=1080] / b", "res:1080"),
        "2160p (VR / 4K)": ("bv*[height<=2160]+ba/b[height<=2160] / bv*+ba/b", "res:2160"),
        "Native (Best)": ("bv*+ba/b", ""),
        "Audio Only": ("ba/b", ""),
    }
    fmt_str, res_sort = res_map.get(res_choice, res_map["360p"])
    codec_sort_map = {
        "AV1 + Opus (Smallest Size)": ["vcodec:av01", "acodec:opus"],
        "VP9 + Opus": ["vcodec:vp9", "acodec:opus"],
        "H.264 + AAC (Oculus Go / Quest)": ["vcodec:h264", "acodec:m4a", "ext:mp4:m4a"],
        "HEVC + AAC (Quest 2 / 3)": ["vcodec:h265", "acodec:m4a", "ext:mp4:m4a"],
        "Audio Only (MP3)": ["acodec:mp3", "acodec:m4a", "acodec:opus"],
        "Audio Only (Opus)": ["acodec:opus"],
    }
    sort_list = list(codec_sort_map.get(codec_choice, ["vcodec:av01", "acodec:opus"]))
    if res_sort:
        sort_list.append(res_sort)

    suffix = "" if vr_tag.startswith("None") else vr_tag
    is_playlist = pl_mode != "Single Video"
    if is_playlist:
        outtmpl = os.path.join(out_dir, "%(playlist_title|Playlist)s", f"%(playlist_index)02d - %(title)s{suffix}.%(ext)s")
    else:
        outtmpl = os.path.join(out_dir, f"%(title)s{suffix}.%(ext)s")

    deno_path = shutil.which("deno") or "/home/linuxbrew/.linuxbrew/bin/deno"
    os.makedirs(CFG_DIR, exist_ok=True)

    postprocessors = []
    opts = {
        "format": fmt_str,
        "format_sort": sort_list,
        "outtmpl": outtmpl,
        "progress_hooks": [progress_cb],
        "noplaylist": not is_playlist,
        "ignoreerrors": True,
        "quiet": True,
        "no_warnings": True,
        "ffmpeg_location": shutil.which("ffmpeg") or "/usr/bin/ffmpeg",
        "js_runtimes": {"deno": {"path": deno_path}},
        "remote_components": ["ejs:github"],
    }

    if is_playlist:
        opts["download_archive"] = os.path.join(CFG_DIR, "archive.txt")
        if pl_mode == "Playlist Range" and pl_items.strip():
            opts["playlist_items"] = pl_items.strip()

    is_audio_only = codec_choice.startswith("Audio Only") or res_choice == "Audio Only" or container in ("mp3", "opus")

    if eng_subs and not is_audio_only:
        opts["writesubtitles"] = True
        opts["writeautomaticsub"] = True
        opts["subtitleslangs"] = ["en.*", "en", "-live_chat"]
        opts["subtitlesformat"] = "srt/vtt/best"
        postprocessors.append({"key": "FFmpegSubtitlesConvertor", "format": "srt", "when": "before_dl"})

    if sb_enabled:
        cats = SB_MODES.get(sb_mode, ["sponsor", "selfpromo"])
        postprocessors.append({"key": "SponsorBlock", "categories": cats, "when": "after_filter"})
        postprocessors.append({"key": "ModifyChapters", "remove_sponsor_segments": cats, "force_keyframes": False})

    if is_audio_only:
        opts["format"] = "ba/b"
        target_audio = "opus" if (codec_choice == "Audio Only (Opus)" or container == "opus") else "mp3"
        postprocessors.append({"key": "FFmpegExtractAudio", "preferredcodec": target_audio, "preferredquality": "0"})
    else:
        target_cont = container if container in ("mkv", "mp4", "webm") else "mkv"
        opts["merge_output_format"] = target_cont
        if eng_subs and target_cont in ("mkv", "mp4"):
            postprocessors.append({"key": "FFmpegEmbedSubtitle", "already_have_subtitle": False})

    if postprocessors:
        opts["postprocessors"] = postprocessors

    if browser_choice.startswith("Firefox"):
        ff_dir = resolve_firefox_profile()
        opts["cookiesfrombrowser"] = ("firefox", ff_dir) if ff_dir else ("firefox",)
    elif browser_choice == "Chrome":
        opts["cookiesfrombrowser"] = ("chrome",)
    elif browser_choice == "Chromium":
        opts["cookiesfrombrowser"] = ("chromium",)
    elif browser_choice == "Brave":
        opts["cookiesfrombrowser"] = ("brave",)
    if referer:
        clean_ref = sanitize_http_url(referer)
        if clean_ref:
            opts["http_headers"] = {"Referer": clean_ref}
    return opts

STREAM_RECEIVER_HOST = "127.0.0.1"
STREAM_RECEIVER_PORT = 17420
FIREFOX_UA = "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0"
STREAM_REFERERS = {}
REFERERS_LOCK = threading.Lock()
MANIFEST_URL_RE = re.compile(r'https?://[^\s"\'<>\\)\]},]+', re.IGNORECASE)

def sanitize_http_url(raw):
    if not isinstance(raw, str):
        return None
    t = raw.strip()
    if not t or any(c in t for c in ("\r", "\n", "\x00")):
        return None
    low = t.lower()
    if low.startswith("http://") or low.startswith("https://"):
        return t
    return None

def is_manifest_url(url):
    path_part = url.split("#", 1)[0].split("?", 1)[0].lower()
    return path_part.endswith(".m3u8") or path_part.endswith(".mpd")

def url_origin(url):
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme in ("http", "https") and parsed.netloc:
        return f"{parsed.scheme}://{parsed.netloc}/"
    return None

def short_display_url(url):
    return (url[:61] + "...") if len(url) > 64 else url

def extract_manifest_urls(text):
    if not text:
        return []
    normalized = (
        text.replace("\\/", "/")
        .replace("\\u002F", "/")
        .replace("\\u002f", "/")
        .replace("\\u003A", ":")
        .replace("\\u003a", ":")
        .replace("\\u0026", "&")
        .replace("&amp;", "&")
    )
    found = []
    seen = set()
    for match in MANIFEST_URL_RE.findall(normalized):
        cand = match.rstrip(".;,")
        if "`" in cand:
            cand = cand.split("`", 1)[0]
        clean = sanitize_http_url(cand)
        if clean and is_manifest_url(clean) and clean not in seen:
            seen.add(clean)
            found.append(clean)
    return found

def _collect_json_manifests(obj, out, seen):
    if isinstance(obj, dict):
        for k, v in obj.items():
            if k in ("manifest_url", "url") and isinstance(v, str):
                clean = sanitize_http_url(v)
                if clean and is_manifest_url(clean) and clean not in seen:
                    seen.add(clean)
                    out.append(clean)
            elif k in ("formats", "entries", "requested_formats"):
                _collect_json_manifests(v, out, seen)
    elif isinstance(obj, list):
        for item in obj:
            _collect_json_manifests(item, out, seen)

def sniff_with_ytdlp(page_url):
    ytdlp_bin = shutil.which("yt-dlp")
    ff_dir = resolve_firefox_profile()
    ff_arg = f"firefox:{ff_dir}" if ff_dir else "firefox"
    env = os.environ.copy()
    if ytdlp_bin:
        cmd = [ytdlp_bin]
    else:
        cmd = [sys.executable, "-m", "yt_dlp"]
        for cand in ("/home/deck/Applications/yt-dlp-master", os.path.join(_app_dir, "yt-dlp-master")):
            if os.path.isdir(cand):
                env["PYTHONPATH"] = cand + (os.pathsep + env["PYTHONPATH"] if env.get("PYTHONPATH") else "")
                break
    cmd.extend(["--dump-single-json", "--no-playlist", "--cookies-from-browser", ff_arg, "--", page_url])
    try:
        res = subprocess.run(cmd, capture_output=True, text=True, timeout=25, env=env)
        if res.returncode == 0 and res.stdout.strip():
            found, seen = [], set()
            try:
                data = _json.loads(res.stdout)
                _collect_json_manifests(data, found, seen)
            except Exception:
                pass
            for u in extract_manifest_urls(res.stdout):
                if u not in seen:
                    seen.add(u)
                    found.append(u)
            return found
    except Exception:
        pass
    return []

def sniff_with_playwright(page_url):
    try:
        from playwright.sync_api import sync_playwright
    except Exception:
        return []
    found, seen = [], set()
    def add_url(u):
        clean = sanitize_http_url(u)
        if clean and is_manifest_url(clean) and clean not in seen:
            seen.add(clean)
            found.append(clean)
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True)
            ctx = browser.new_context(user_agent=FIREFOX_UA)
            page = ctx.new_page()
            page.on("request", lambda req: add_url(req.url))
            page.on("response", lambda res: add_url(res.url))
            try:
                page.goto(page_url, wait_until="networkidle", timeout=15000)
            except Exception:
                pass
            try:
                for u in extract_manifest_urls(page.content()):
                    add_url(u)
            except Exception:
                pass
            browser.close()
    except Exception:
        pass
    return found

def sniff_with_headless_browser(page_url):
    tmp_dir = tempfile.mkdtemp(prefix="ytdlp_sniff_")
    try:
        netlog_path = os.path.join(tmp_dir, "netlog.json")
        cmd_prefix = None
        for bin_name in ("chromium", "google-chrome", "chromium-browser"):
            path = shutil.which(bin_name)
            if path:
                cmd_prefix = [path]
                break
        if cmd_prefix is None and shutil.which("flatpak"):
            try:
                chk = subprocess.run(["flatpak", "info", "org.chromium.Chromium"], capture_output=True, timeout=5)
                if chk.returncode == 0:
                    cmd_prefix = ["flatpak", "run", "org.chromium.Chromium"]
            except Exception:
                pass
        if cmd_prefix is not None:
            cmd = cmd_prefix + [
                "--headless=new",
                "--disable-gpu",
                "--no-sandbox",
                "--dump-dom",
                "--virtual-time-budget=8000",
                f"--log-net-log={netlog_path}",
                f"--user-agent={FIREFOX_UA}",
                page_url,
            ]
            combined = ""
            try:
                res = subprocess.run(cmd, capture_output=True, text=True, timeout=20)
                combined += res.stdout or ""
            except subprocess.TimeoutExpired as exc:
                if exc.stdout:
                    combined += exc.stdout.decode("utf-8", errors="ignore") if isinstance(exc.stdout, bytes) else exc.stdout
            except Exception:
                pass
            if os.path.exists(netlog_path):
                try:
                    with open(netlog_path, "r", encoding="utf-8", errors="ignore") as f:
                        combined += "\n" + f.read()
                except Exception:
                    pass
            urls = extract_manifest_urls(combined)
            if urls:
                return urls

        ff_bin = shutil.which("firefox")
        if ff_bin:
            moz_log_base = os.path.join(tmp_dir, "ff.log")
            shot_path = os.path.join(tmp_dir, "ff.png")
            env = os.environ.copy()
            env["MOZ_LOG"] = "nsHttp:3"
            env["MOZ_LOG_FILE"] = moz_log_base
            try:
                subprocess.run([ff_bin, "--headless", "--screenshot", shot_path, page_url], capture_output=True, timeout=18, env=env)
            except Exception:
                pass
            combined = ""
            for name in os.listdir(tmp_dir):
                if name.startswith("ff.log"):
                    try:
                        with open(os.path.join(tmp_dir, name), "r", encoding="utf-8", errors="ignore") as f:
                            combined += "\n" + f.read()
                    except Exception:
                        pass
            urls = extract_manifest_urls(combined)
            if urls:
                return urls
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)
    return []

def sniff_with_html_fetch(page_url):
    try:
        req = urllib.request.Request(
            page_url,
            headers={
                "User-Agent": FIREFOX_UA,
                "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            },
        )
        with urllib.request.urlopen(req, timeout=12) as resp:
            raw = resp.read(4 * 1024 * 1024)
            text = raw.decode("utf-8", errors="ignore")
            return extract_manifest_urls(text)
    except Exception:
        return []

def sniff_single_page(page_url):
    urls = sniff_with_ytdlp(page_url)
    if urls:
        return urls
    urls = sniff_with_playwright(page_url)
    if urls:
        return urls
    urls = sniff_with_headless_browser(page_url)
    if urls:
        return urls
    return sniff_with_html_fetch(page_url)

THEMES = {
    "01. Windows 95 / 98 Classic":   {"bg": "#c0c0c0", "card": "#ffffff", "fg": "#000000", "muted": "#404040", "accent": "#000080", "btn": "#000080", "btn_fg": "#ffffff", "upd": "#008080", "mp3": "#800080", "field_fg": "#000000", "relief": "raised"},
    "02. Windows XP Luna Blue":      {"bg": "#ece9d8", "card": "#ffffff", "fg": "#000000", "muted": "#4b4b4b", "accent": "#0054e3", "btn": "#3c9a2e", "btn_fg": "#ffffff", "upd": "#0054e3", "mp3": "#d96b00", "field_fg": "#000000", "relief": "groove"},
    "03. Windows 7 Aero":            {"bg": "#d9e4f1", "card": "#ffffff", "fg": "#0f172a", "muted": "#334155", "accent": "#005a9e", "btn": "#1e73be", "btn_fg": "#ffffff", "upd": "#0f766e", "mp3": "#6d28d9", "field_fg": "#0f172a", "relief": "groove"},
    "04. Windows 3.1 Classic":       {"bg": "#c0c0c0", "card": "#ffffff", "fg": "#000000", "muted": "#333333", "accent": "#0000a8", "btn": "#0000a8", "btn_fg": "#ffffff", "upd": "#008000", "mp3": "#800000", "field_fg": "#000000", "relief": "raised"},
    "05. Mac OS 9 Platinum":         {"bg": "#dddddd", "card": "#ffffff", "fg": "#111111", "muted": "#444444", "accent": "#333399", "btn": "#333399", "btn_fg": "#ffffff", "upd": "#2b6cb0", "mp3": "#6b46c1", "field_fg": "#111111", "relief": "ridge"},
    "06. Mac OS X 10.0 Aqua":        {"bg": "#e8eaed", "card": "#ffffff", "fg": "#1d1d1f", "muted": "#515154", "accent": "#0066cc", "btn": "#007aff", "btn_fg": "#ffffff", "upd": "#0051a8", "mp3": "#5856d6", "field_fg": "#1d1d1f", "relief": "groove"},
    "07. NeXTSTEP Workstation":      {"bg": "#555555", "card": "#2b2b2b", "fg": "#ffffff", "muted": "#d4d4d4", "accent": "#ffffff", "btn": "#333333", "btn_fg": "#ffffff", "upd": "#444444", "mp3": "#1f1f1f", "field_fg": "#ffffff", "relief": "raised"},
    "08. BeOS R5 Desktop":           {"bg": "#d8d8d8", "card": "#ffffff", "fg": "#111111", "muted": "#4a4a4a", "accent": "#2b65ec", "btn": "#e5a91a", "btn_fg": "#000000", "upd": "#2b65ec", "mp3": "#b45309", "field_fg": "#111111", "relief": "raised"},
    "09. Amiga Workbench 1.3":       {"bg": "#0055aa", "card": "#003b7a", "fg": "#ffffff", "muted": "#cce4ff", "accent": "#ff8800", "btn": "#ff8800", "btn_fg": "#000000", "upd": "#003b7a", "mp3": "#ffaa33", "field_fg": "#ffffff", "relief": "raised"},
    "10. Commodore 64 BASIC":        {"bg": "#7c70da", "card": "#3e31a2", "fg": "#ffffff", "muted": "#d8d4ff", "accent": "#ffffff", "btn": "#3e31a2", "btn_fg": "#a59fff", "upd": "#3e31a2", "mp3": "#5b4ec4", "field_fg": "#a59fff", "relief": "sunken"},
    "11. Steam Classic 2003":        {"bg": "#4c5844", "card": "#3e4637", "fg": "#d8ded3", "muted": "#a0aa95", "accent": "#c4b550", "btn": "#5a6a50", "btn_fg": "#ffffff", "upd": "#3e4637", "mp3": "#8c7f32", "field_fg": "#ffffff", "relief": "raised"},
    "12. Ubuntu 8.04 Human":         {"bg": "#ede9e3", "card": "#ffffff", "fg": "#2c231e", "muted": "#5c4d44", "accent": "#dd4814", "btn": "#dd4814", "btn_fg": "#ffffff", "upd": "#772953", "mp3": "#b33a10", "field_fg": "#2c231e", "relief": "groove"},
}

THEME_CFG = os.path.join(CFG_DIR, "theme.json")

def load_saved_theme():
    try:
        with open(THEME_CFG) as f:
            name = _json.load(f).get("theme", "")
            if name in THEMES:
                return name
    except Exception:
        pass
    return "01. Windows 95 / 98 Classic"

def apply_theme(name):
    t = THEMES.get(name, THEMES["01. Windows 95 / 98 Classic"])
    os.makedirs(CFG_DIR, exist_ok=True)
    with open(THEME_CFG, "w") as f:
        _json.dump({"theme": name}, f)

    style = ttk.Style()
    try:
        style.theme_use("clam")
    except Exception:
        pass
    style.configure("TCombobox", fieldbackground=t["card"], background=t["bg"], foreground=t["field_fg"], arrowcolor=t["fg"])
    style.map("TCombobox", fieldbackground=[("readonly", t["card"])], foreground=[("readonly", t["field_fg"])])
    style.configure("Horizontal.TProgressbar", troughcolor=t["card"], background=t["btn"], bordercolor=t["muted"], lightcolor=t["btn"], darkcolor=t["btn"])

    accent_hexes = {v["accent"].lower() for v in THEMES.values()} | {"#38bdf8", "#7dd3fc"}
    muted_hexes = {v["muted"].lower() for v in THEMES.values()} | {"#94a3b8"}

    def walk(w):
        cls = w.winfo_class()
        try:
            if cls in ("Tk", "Frame"):
                w.configure(bg=t["bg"])
            elif cls == "Label":
                fg_cur = str(w.cget("fg")).lower()
                if fg_cur in accent_hexes:
                    w.configure(bg=t["bg"], fg=t["accent"])
                elif fg_cur in muted_hexes:
                    w.configure(bg=t["bg"], fg=t["muted"])
                else:
                    w.configure(bg=t["bg"], fg=t["fg"])
            elif cls in ("Entry", "Text"):
                w.configure(bg=t["card"], fg=t["field_fg"], insertbackground=t["field_fg"], relief="sunken", bd=2)
            elif cls == "Checkbutton":
                w.configure(bg=t["bg"], fg=t["fg"], selectcolor=t["card"], activebackground=t["bg"], activeforeground=t["fg"])
            elif cls == "Button":
                txt = str(w.cget("text"))
                rel = t.get("relief", "raised")
                if txt.startswith("Mode:"):
                    w.configure(bg=t["mp3"] if audio_mode_active.get() else t["btn"], fg=t["btn_fg"], relief=rel, bd=2)
                elif txt in ("Enter / Download", "Download"):
                    w.configure(bg=t["btn"], fg=t["btn_fg"], relief=rel, bd=2)
                elif txt == "Update Components":
                    w.configure(bg=t["upd"], fg=t["btn_fg"], relief=rel, bd=2)
                elif txt == "Clear":
                    w.configure(bg=t["bg"], fg=t["muted"], relief=rel, bd=2)
                else:
                    w.configure(bg=t["bg"], fg=t["fg"], relief=rel, bd=2)
        except Exception:
            pass
        for child in w.winfo_children():
            walk(child)

    walk(root)

root = tk.Tk()
root.title("yt-dlp Studio — 240p/360p Video, MP3 Audio, Playlists & Oculus 3D")
root.geometry("630x695")
root.configure(bg="#0b1120")
root.resizable(True, True)
root.wm_attributes("-topmost", False)
root.bind("<FocusOut>", lambda _e: root.wm_attributes("-topmost", False))
root.attributes("-topmost", False)

hdr = tk.Frame(root, bg="#0b1120")
hdr.pack(fill="x", padx=22, pady=(12, 4))
hdr_left = tk.Frame(hdr, bg="#0b1120")
hdr_left.pack(side="left")
tk.Label(hdr_left, text="yt-dlp Studio", font=("sans-serif", 15, "bold"), fg="#38bdf8", bg="#0b1120").pack(anchor="w")
sub_var = tk.StringVar(value=f"yt-dlp {yt_dlp.version.__version__} • 240p/360p AV1+Opus / MP3 Audio • Playlists • SponsorBlock")
tk.Label(hdr_left, textvariable=sub_var, font=("sans-serif", 8), fg="#94a3b8", bg="#0b1120").pack(anchor="w")

audio_mode_active = tk.BooleanVar(value=False)
def toggle_top_mode():
    if not audio_mode_active.get():
        audio_mode_active.set(True)
        mode_btn.config(text="Mode: MP3 Audio Only", bg="#9333ea", fg="#ffffff")
        preset_var.set("Audio Only — MP3 (.mp3)")
        res_var.set("Audio Only"); codec_var.set("Audio Only (MP3)"); cont_var.set("mp3"); vr_var.set("None (2D)")
        status_var.set("Switched to MP3 Audio Only mode (.mp3)")
        apply_theme(theme_var.get())
    else:
        audio_mode_active.set(False)
        mode_btn.config(text="Mode: Video (360p)", bg="#0284c7", fg="#ffffff")
        preset_var.set("Ultra-Light 2D — 360p AV1 + Opus (Default)")
        res_var.set("360p"); codec_var.set("AV1 + Opus (Smallest Size)"); cont_var.set("mkv"); vr_var.set("None (2D)")
        status_var.set("Switched to Video mode (360p AV1 + Opus)")
        apply_theme(theme_var.get())

mode_btn = tk.Button(hdr, text="Mode: Video (360p)", command=toggle_top_mode, bg="#0284c7", fg="#ffffff", font=("sans-serif", 9, "bold"), relief="flat", padx=12, pady=6)
mode_btn.pack(side="right")

theme_var = tk.StringVar(value=load_saved_theme())
theme_cb = ttk.Combobox(hdr, textvariable=theme_var, values=list(THEMES.keys()), state="readonly", width=23)
theme_cb.pack(side="right", padx=(0, 8))
theme_cb.bind("<<ComboboxSelected>>", lambda _e: apply_theme(theme_var.get()))

f_url = tk.Frame(root, bg="#0b1120")
f_url.pack(fill="x", padx=22, pady=4)
top_bar = tk.Frame(f_url, bg="#0b1120")
top_bar.pack(fill="x")
tk.Label(top_bar, text="Video or Playlist URLs (one per line):", fg="#e2e8f0", bg="#0b1120", font=("sans-serif", 9, "bold")).pack(side="left")

def paste_url():
    try:
        clip = root.clipboard_get().strip()
    except Exception:
        clip = ""
    if not clip:
        status_var.set("Clipboard is empty.")
        return
    cur = url_text.get("1.0", "end").strip()
    url_text.delete("1.0", "end")
    url_text.insert("1.0", (cur + "\n" + clip) if cur else clip)
    count = len([u for u in url_text.get("1.0", "end").splitlines() if u.strip()])
    status_var.set(f"Pasted! {count} URL(s) in queue.")

def copy_urls():
    try:
        if url_text.tag_ranges("sel"):
            txt = url_text.get("sel.first", "sel.last")
        else:
            txt = url_text.get("1.0", "end").strip()
        if txt:
            root.clipboard_clear()
            root.clipboard_append(txt)
            status_var.set("Copied URL(s) to clipboard.")
    except Exception:
        pass

def cut_urls():
    try:
        if url_text.tag_ranges("sel"):
            txt = url_text.get("sel.first", "sel.last")
            root.clipboard_clear()
            root.clipboard_append(txt)
            url_text.delete("sel.first", "sel.last")
            status_var.set("Cut selection to clipboard.")
    except Exception:
        pass

top_enter_btn = tk.Button(top_bar, text="Enter / Download", command=lambda: start_download(), bg="#0284c7", fg="#ffffff", font=("sans-serif", 9, "bold"), relief="flat", padx=12, pady=2)
top_enter_btn.pack(side="right", padx=(6, 0))
tk.Button(top_bar, text="Clear", command=lambda: (url_text.delete("1.0", "end"), status_var.set("Queue cleared.")), bg="#1e293b", fg="#94a3b8", font=("sans-serif", 9), relief="flat", padx=8, pady=2).pack(side="right", padx=(6, 0))
tk.Button(top_bar, text="Copy", command=copy_urls, bg="#1e293b", fg="#38bdf8", font=("sans-serif", 9, "bold"), relief="flat", padx=10, pady=2).pack(side="right", padx=(6, 0))
tk.Button(top_bar, text="Paste", command=paste_url, bg="#1e293b", fg="#38bdf8", font=("sans-serif", 9, "bold"), relief="flat", padx=12, pady=2).pack(side="right", padx=(6, 0))
sniff_btn = tk.Button(top_bar, text="Sniff Page", command=lambda: start_sniff(), bg="#1e293b", fg="#38bdf8", font=("sans-serif", 9, "bold"), relief="flat", padx=10, pady=2)
sniff_btn.pack(side="right")

url_text = tk.Text(f_url, height=3, bg="#1e293b", fg="#ffffff", insertbackground="#ffffff", relief="flat", font=("sans-serif", 10), wrap="none")
url_text.pack(fill="x", pady=(4, 0))
url_text.bind("<Control-Return>", lambda _e: (start_download(), "break")[1])

url_ctx_menu = tk.Menu(url_text, tearoff=0)
url_ctx_menu.add_command(label="Cut", command=cut_urls)
url_ctx_menu.add_command(label="Copy", command=copy_urls)
url_ctx_menu.add_command(label="Paste (New Line)", command=paste_url)
url_ctx_menu.add_separator()
url_ctx_menu.add_command(label="Select All", command=lambda: url_text.tag_add("sel", "1.0", "end"))
url_ctx_menu.add_command(label="Clear Box", command=lambda: (url_text.delete("1.0", "end"), status_var.set("Queue cleared.")))

def show_url_ctx_menu(event):
    try:
        url_ctx_menu.tk_popup(event.x_root, event.y_root)
    finally:
        url_ctx_menu.grab_release()

url_text.bind("<Button-3>", show_url_ctx_menu)

f_pl = tk.Frame(root, bg="#0b1120")
f_pl.pack(fill="x", padx=22, pady=5)
tk.Label(f_pl, text="Playlist Mode:", fg="#7dd3fc", bg="#0b1120", font=("sans-serif", 9, "bold")).pack(side="left")
pl_mode_var = tk.StringVar(value="Single Video")
ttk.Combobox(f_pl, textvariable=pl_mode_var, values=["Single Video", "Full Playlist", "Playlist Range"], state="readonly", width=18).pack(side="left", padx=(8, 12))
tk.Label(f_pl, text="Range (e.g. 1-10):", fg="#cbd5e1", bg="#0b1120").pack(side="left")
pl_items_var = tk.StringVar(value="")
tk.Entry(f_pl, textvariable=pl_items_var, bg="#1e293b", fg="#ffffff", insertbackground="#ffffff", relief="flat", width=14).pack(side="left", padx=(6, 0), ipady=3)

f_pre = tk.Frame(root, bg="#0b1120")
f_pre.pack(fill="x", padx=22, pady=4)
tk.Label(f_pre, text="Quick Preset:", fg="#7dd3fc", bg="#0b1120", font=("sans-serif", 9, "bold")).pack(anchor="w")
preset_var = tk.StringVar(value="Ultra-Light 2D — 360p AV1 + Opus (Default)")
preset_cb = ttk.Combobox(f_pre, textvariable=preset_var, values=list(PRESETS.keys()), state="readonly", width=68)
preset_cb.pack(fill="x", pady=(3, 0))

grid = tk.Frame(root, bg="#0b1120")
grid.pack(fill="x", padx=22, pady=4)
grid.columnconfigure(0, weight=1)
grid.columnconfigure(1, weight=1)

tk.Label(grid, text="Max Resolution Priority:", fg="#cbd5e1", bg="#0b1120").grid(row=0, column=0, sticky="w")
res_var = tk.StringVar(value="360p")
ttk.Combobox(grid, textvariable=res_var, values=RES_CHOICES, state="readonly", width=28).grid(row=1, column=0, sticky="ew", padx=(0, 8), pady=(2, 6))

tk.Label(grid, text="Video + Audio Codec Priority:", fg="#cbd5e1", bg="#0b1120").grid(row=0, column=1, sticky="w", padx=(8, 0))
codec_var = tk.StringVar(value="AV1 + Opus (Smallest Size)")
ttk.Combobox(grid, textvariable=codec_var, values=CODEC_CHOICES, state="readonly", width=30).grid(row=1, column=1, sticky="ew", padx=(8, 0), pady=(2, 6))

tk.Label(grid, text="Output Container:", fg="#cbd5e1", bg="#0b1120").grid(row=2, column=0, sticky="w")
cont_var = tk.StringVar(value="mkv")
ttk.Combobox(grid, textvariable=cont_var, values=CONTAINER_CHOICES, state="readonly", width=28).grid(row=3, column=0, sticky="ew", padx=(0, 8), pady=(2, 4))

tk.Label(grid, text="Oculus Go / Quest 3D Tag:", fg="#cbd5e1", bg="#0b1120").grid(row=2, column=1, sticky="w", padx=(8, 0))
vr_var = tk.StringVar(value="None (2D)")
ttk.Combobox(grid, textvariable=vr_var, values=VR_TAG_CHOICES, state="readonly", width=30).grid(row=3, column=1, sticky="ew", padx=(8, 0), pady=(2, 4))

def on_preset_change(_evt=None):
    vals = PRESETS.get(preset_var.get())
    if vals:
        res_var.set(vals[0]); codec_var.set(vals[1]); cont_var.set(vals[2]); vr_var.set(vals[3])
        is_mp3 = vals[2] == "mp3"
        audio_mode_active.set(is_mp3)
        mode_btn.config(text="Mode: MP3 Audio Only" if is_mp3 else f"Mode: Video ({vals[0]})")
        apply_theme(theme_var.get())

preset_cb.bind("<<ComboboxSelected>>", on_preset_change)

subs_var = tk.BooleanVar(value=True)
tk.Checkbutton(root, text="Download English subtitles & auto-translate foreign languages to English (.srt + embedded)", variable=subs_var, fg="#e2e8f0", bg="#0b1120", selectcolor="#1e293b", activebackground="#0b1120", activeforeground="#e2e8f0").pack(anchor="w", padx=20, pady=(4, 2))

f_sb = tk.Frame(root, bg="#0b1120")
f_sb.pack(fill="x", padx=20, pady=(2, 2))
sb_var = tk.BooleanVar(value=True)
tk.Checkbutton(f_sb, text="Skip Sponsors (SponsorBlock):", variable=sb_var, fg="#e2e8f0", bg="#0b1120", selectcolor="#1e293b", activebackground="#0b1120", activeforeground="#e2e8f0").pack(side="left")
sb_mode_var = tk.StringVar(value="Sponsors & Self-Promo (Default)")
ttk.Combobox(f_sb, textvariable=sb_mode_var, values=list(SB_MODES.keys()), state="readonly", width=32).pack(side="right", padx=(6, 2))

f_ck = tk.Frame(root, bg="#0b1120")
f_ck.pack(fill="x", padx=22, pady=4)
tk.Label(f_ck, text="Browser Cookies (Fixes 403 / Age-Restricted):", fg="#cbd5e1", bg="#0b1120").pack(anchor="w")
r_ck = tk.Frame(f_ck, bg="#0b1120")
r_ck.pack(fill="x", pady=(2, 0))
cookie_var = tk.StringVar(value="Firefox (Auto)")
ttk.Combobox(r_ck, textvariable=cookie_var, values=["Firefox (Auto)", "None", "Chrome", "Chromium", "Brave"], state="readonly", width=26).pack(side="left", fill="x", expand=True)
tk.Button(r_ck, text="Use Firefox Cookies", command=lambda: (cookie_var.set("Firefox (Auto)"), status_var.set("Enabled automatic Firefox cookies!")), bg="#1e293b", fg="#7dd3fc", relief="flat", padx=12, pady=3).pack(side="left", padx=(8, 0))

f_dir = tk.Frame(root, bg="#0b1120")
f_dir.pack(fill="x", padx=22, pady=4)
tk.Label(f_dir, text="Save Folder:", fg="#cbd5e1", bg="#0b1120").pack(anchor="w")
r_dir = tk.Frame(f_dir, bg="#0b1120")
r_dir.pack(fill="x", pady=(2, 0))
dir_var = tk.StringVar(value="/home/deck/Downloads")
tk.Entry(r_dir, textvariable=dir_var, bg="#1e293b", fg="#e2e8f0", relief="flat").pack(side="left", fill="x", expand=True, ipady=4)
tk.Button(r_dir, text="Browse", command=lambda: dir_var.set(filedialog.askdirectory(initialdir=dir_var.get()) or dir_var.get()), bg="#1e293b", fg="#7dd3fc", relief="flat", padx=10, pady=3).pack(side="left", padx=(6, 0))

prog_var = tk.DoubleVar(value=0.0)
ttk.Progressbar(root, variable=prog_var, maximum=100.0).pack(fill="x", padx=22, pady=(8, 4))
status_var = tk.StringVar(value=f"Ready — Video Mode (360p AV1+Opus) • Listening on {STREAM_RECEIVER_HOST}:{STREAM_RECEIVER_PORT}")
tk.Label(root, textvariable=status_var, fg="#94a3b8", bg="#0b1120", font=("sans-serif", 9)).pack(padx=22, anchor="w")

def add_received_stream(url, referer=None):
    if referer:
        with REFERERS_LOCK:
            STREAM_REFERERS[url] = referer
    lines = [line.strip() for line in url_text.get("1.0", "end").splitlines() if line.strip()]
    if url not in lines:
        lines.append(url)
        url_text.delete("1.0", "end")
        url_text.insert("1.0", "\n".join(lines))
        status_var.set(f"Received stream from browser: {short_display_url(url)}")
    else:
        status_var.set(f"Stream already in queue (Referer updated): {short_display_url(url)}")

def apply_sniff_results(replace_map, total_pages, total_found):
    lines = [line.strip() for line in url_text.get("1.0", "end").splitlines() if line.strip()]
    out_lines = []
    seen = set()
    remaining = dict(replace_map)
    for line in lines:
        if line in remaining:
            for m in remaining.pop(line):
                if m not in seen:
                    seen.add(m)
                    out_lines.append(m)
        elif line not in seen:
            seen.add(line)
            out_lines.append(line)
    for manifests in remaining.values():
        for m in manifests:
            if m not in seen:
                seen.add(m)
                out_lines.append(m)
    if out_lines:
        url_text.delete("1.0", "end")
        url_text.insert("1.0", "\n".join(out_lines))
    prog_var.set(100.0)
    for b in (dl_btn, top_enter_btn, upd_btn, sniff_btn):
        b.config(state="normal")
    if total_found > 0:
        status_var.set(f"Sniffed {total_found} stream URL(s) from {total_pages} page(s) (Referer saved).")
    else:
        status_var.set("No .m3u8/.mpd streams found — try playing the video with the Tampermonkey Stream Catcher.")

def start_stream_receiver():
    class StreamHandler(BaseHTTPRequestHandler):
        def log_message(self, format, *args):
            pass

        def _send_cors(self, status_code, content_type, body_bytes):
            self.send_response(status_code)
            self.send_header("Access-Control-Allow-Origin", "*")
            self.send_header("Access-Control-Allow-Headers", "Content-Type")
            self.send_header("Access-Control-Allow-Methods", "POST, GET, OPTIONS")
            self.send_header("Access-Control-Allow-Private-Network", "true")
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body_bytes)))
            self.end_headers()
            if body_bytes:
                self.wfile.write(body_bytes)

        def do_OPTIONS(self):
            self._send_cors(204, "text/plain", b"")

        def do_GET(self):
            path = urllib.parse.urlsplit(self.path).path
            if path in ("/", "/status", "/ping"):
                self._send_cors(200, "application/json", b'{"ok":true,"app":"yt-dlp-studio"}')
            else:
                self._send_cors(404, "application/json", b'{"ok":false,"error":"not found"}')

        def do_POST(self):
            path = urllib.parse.urlsplit(self.path).path
            if path != "/add":
                self._send_cors(404, "application/json", b'{"ok":false,"error":"not found"}')
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                length = 0
            if length > 1_048_576:
                self._send_cors(413, "application/json", b'{"ok":false,"error":"payload too large"}')
                return
            raw_body = self.rfile.read(length).decode("utf-8", errors="ignore")
            ctype = (self.headers.get("Content-Type") or "").lower()
            raw_url = None
            raw_ref = None
            if "json" in ctype or raw_body.lstrip().startswith("{"):
                try:
                    data = _json.loads(raw_body)
                    if isinstance(data, dict):
                        raw_url = data.get("url")
                        raw_ref = data.get("referer")
                except Exception:
                    pass
            else:
                form = urllib.parse.parse_qs(raw_body, keep_blank_values=False)
                raw_url = (form.get("url") or [None])[0]
                raw_ref = (form.get("referer") or [None])[0]
            clean_url = sanitize_http_url(raw_url)
            if not clean_url:
                self._send_cors(400, "application/json", b'{"ok":false,"error":"missing or invalid url"}')
                return
            clean_ref = sanitize_http_url(raw_ref)
            if clean_ref:
                with REFERERS_LOCK:
                    STREAM_REFERERS[clean_url] = clean_ref
            root.after(0, lambda u=clean_url, r=clean_ref: add_received_stream(u, r))
            resp = _json.dumps({"ok": True, "url": clean_url}).encode("utf-8")
            self._send_cors(200, "application/json", resp)

    def serve():
        try:
            server = ThreadingHTTPServer((STREAM_RECEIVER_HOST, STREAM_RECEIVER_PORT), StreamHandler)
            server.daemon_threads = True
            server.serve_forever()
        except OSError as exc:
            root.after(0, lambda e=str(exc): status_var.set(f"Stream receiver ({STREAM_RECEIVER_HOST}:{STREAM_RECEIVER_PORT}) unavailable: {e}"))

    threading.Thread(target=serve, daemon=True).start()

def start_sniff():
    urls = [line.strip() for line in url_text.get("1.0", "end").splitlines() if sanitize_http_url(line.strip()) and not is_manifest_url(line.strip())]
    if not urls:
        status_var.set("Paste at least one webpage URL (non-.m3u8/.mpd) to sniff.")
        return
    for b in (dl_btn, top_enter_btn, upd_btn, sniff_btn):
        b.config(state="disabled")
    prog_var.set(10.0)
    total_n = len(urls)

    def worker():
        replace_map = {}
        total_found = 0
        for idx, page_url in enumerate(urls, start=1):
            root.after(0, lambda i=idx, u=page_url: (prog_var.set((i - 1) / total_n * 100.0), status_var.set(f"[{i}/{total_n}] Sniffing {short_display_url(u)}...")))
            found = sniff_single_page(page_url)
            if found:
                with REFERERS_LOCK:
                    for m in found:
                        STREAM_REFERERS[m] = page_url
                replace_map[page_url] = found
                total_found += len(found)
        root.after(0, lambda: apply_sniff_results(replace_map, total_n, total_found))

    threading.Thread(target=worker, daemon=True).start()

def start_download():
    urls = [line.strip() for line in url_text.get("1.0", "end").splitlines() if line.strip()]
    if not urls:
        status_var.set("Paste at least one video or playlist URL first.")
        return
    out_dir = dir_var.get().strip() or "/home/deck/Downloads"
    os.makedirs(out_dir, exist_ok=True)
    for b in (dl_btn, top_enter_btn, upd_btn, sniff_btn): b.config(state="disabled")
    prog_var.set(0.0)
    total_n = len(urls)

    def worker():
        try:
            for idx, u in enumerate(urls, start=1):
                prefix = f"[{idx}/{total_n}] "
                root.after(0, lambda p=prefix: (prog_var.set(0.0), status_var.set(f"{p}Fetching metadata & streams...")))

                def hook(d, p=prefix):
                    st = d.get("status")
                    if st == "downloading":
                        tot = d.get("total_bytes") or d.get("total_bytes_estimate") or 0
                        done = d.get("downloaded_bytes") or 0
                        pct = (done / tot * 100.0) if tot > 0 else 0.0
                        spd, eta = d.get("_speed_str", "").strip(), d.get("_eta_str", "").strip()
                        info = d.get("info_dict") or {}
                        pl_i, pl_n = info.get("playlist_index"), info.get("n_entries")
                        pl_tag = f"(Item {pl_i}/{pl_n}) " if pl_i and pl_n else ""
                        root.after(0, lambda: (prog_var.set(pct), status_var.set(f"{p}{pl_tag}{pct:.1f}%  {spd}  ETA {eta}")))
                    elif st == "finished":
                        root.after(0, lambda: (prog_var.set(96.0), status_var.set(f"{p}Post-processing with ffmpeg...")))

                with REFERERS_LOCK:
                    ref_hdr = STREAM_REFERERS.get(u)
                if not ref_hdr and is_manifest_url(u):
                    ref_hdr = url_origin(u)
                opts = build_ytdlp_opts(out_dir, res_var.get(), codec_var.get(), cont_var.get(), vr_var.get(), cookie_var.get(), subs_var.get(), sb_var.get(), sb_mode_var.get(), pl_mode_var.get(), pl_items_var.get(), hook, referer=ref_hdr)
                with yt_dlp.YoutubeDL(opts) as ydl:
                    ydl.download([u])

            root.after(0, lambda: (prog_var.set(100.0), status_var.set(f"Complete! Saved to {out_dir}"), [b.config(state="normal") for b in (dl_btn, top_enter_btn, upd_btn, sniff_btn)]))
        except Exception as exc:
            msg = str(exc)
            root.after(0, lambda: (status_var.set("Error during download"), [b.config(state="normal") for b in (dl_btn, top_enter_btn, upd_btn, sniff_btn)], status_var.set("Download Error: " + msg[:90])))

    threading.Thread(target=worker, daemon=True).start()

def run_self_update(is_auto=False):
    for b in (upd_btn, dl_btn, top_enter_btn, sniff_btn): b.config(state="disabled")
    prog_var.set(10.0)
    tag = "Daily auto-check: " if is_auto else ""
    status_var.set(f"{tag}Updating yt-dlp core from GitHub...")

    def worker():
        global yt_dlp
        log_lines = []
        try:
            tmp_dir = tempfile.mkdtemp(prefix="ytdlp_upd_")
            zip_path = os.path.join(tmp_dir, "yt-dlp-master.zip")
            urllib.request.urlretrieve("https://github.com" + "/yt-dlp/yt-dlp/archive/refs/heads/master.zip", zip_path)
            with zipfile.ZipFile(zip_path, "r") as zf:
                zf.extractall(tmp_dir)
            extracted = os.path.join(tmp_dir, "yt-dlp-master")
            target = "/home/deck/Applications/yt-dlp-master"
            backup = "/home/deck/Applications/yt-dlp-master.bak"
            shutil.rmtree(backup, ignore_errors=True)
            if os.path.exists(target): os.rename(target, backup)
            shutil.move(extracted, target)
            shutil.rmtree(backup, ignore_errors=True)
            shutil.rmtree(tmp_dir, ignore_errors=True)
            for mod_name in [m for m in list(sys.modules) if m == "yt_dlp" or m.startswith("yt_dlp.")]:
                del sys.modules[mod_name]
            yt_dlp = importlib.import_module("yt_dlp")
            new_ver = yt_dlp.version.__version__
            log_lines.append(f"yt-dlp updated to {new_ver}")
            root.after(0, lambda: (prog_var.set(45.0), sub_var.set(f"yt-dlp {new_ver} • 240p/360p AV1+Opus / MP3 Audio • Playlists • SponsorBlock"), status_var.set(f"{tag}Updated yt-dlp to {new_ver} — updating yt-dlp-ejs...")))
            subprocess.run([sys.executable, "-m", "pip", "install", "--user", "--break-system-packages", "-U", "yt-dlp-ejs"], capture_output=True, text=True)
            log_lines.append("yt-dlp-ejs updated")
            root.after(0, lambda: (prog_var.set(70.0), status_var.set(f"{tag}Updating deno & ffmpeg via Homebrew...")))
            brew = shutil.which("brew") or "/home/linuxbrew/.linuxbrew/bin/brew"
            if os.path.exists(brew):
                subprocess.run([brew, "update"], capture_output=True, text=True)
                for pkg in ("deno", "ffmpeg"):
                    res = subprocess.run([brew, "list", pkg], capture_output=True, text=True)
                    cmd = "upgrade" if res.returncode == 0 else "install"
                    subprocess.run([brew, cmd, pkg], capture_output=True, text=True)
                    log_lines.append(f"{pkg} ({cmd}) complete")
            record_update_timestamp()
            root.after(0, lambda: (prog_var.set(100.0), [b.config(state="normal") for b in (dl_btn, top_enter_btn, upd_btn, sniff_btn)], status_var.set("Updated: " + " • ".join(log_lines))))
        except Exception as exc:
            msg = str(exc)
            root.after(0, lambda: ([b.config(state="normal") for b in (dl_btn, top_enter_btn, upd_btn, sniff_btn)], status_var.set("Update Error: " + msg[:90])))

    threading.Thread(target=worker, daemon=True).start()

btns = tk.Frame(root, bg="#0b1120")
btns.pack(pady=10)
dl_btn = tk.Button(btns, text="Download", command=start_download, bg="#0284c7", fg="#ffffff", font=("sans-serif", 10, "bold"), relief="flat", padx=18, pady=6)
dl_btn.pack(side="left", padx=6)
upd_btn = tk.Button(btns, text="Update Components", command=lambda: run_self_update(False), bg="#0f766e", fg="#ffffff", font=("sans-serif", 10, "bold"), relief="flat", padx=14, pady=6)
upd_btn.pack(side="left", padx=6)
tk.Button(btns, text="Open Save Folder", command=lambda: subprocess.Popen(["xdg-open", dir_var.get()]), bg="#1e293b", fg="#7dd3fc", relief="flat", padx=12, pady=6).pack(side="left", padx=6)

apply_theme(theme_var.get())
start_stream_receiver()
if should_auto_update():
    root.after(2000, lambda: run_self_update(True) if str(upd_btn.cget("state")) == "normal" else None)
root.mainloop()
