#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, CornerRadius, Stroke, Vec2};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

const STREAM_RECEIVER_ADDR: &str = "127.0.0.1:17420";
const FIREFOX_UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0";

struct IncomingStream {
    url: String,
    referer: Option<String>,
}

struct SniffResult {
    page_url: String,
    manifests: Vec<String>,
}

fn sanitize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\r')
        || trimmed.contains('\n')
        || trimmed.contains('\0')
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn is_manifest_url(url: &str) -> bool {
    let no_frag = url.split('#').next().unwrap_or(url);
    let path_part = no_frag.split('?').next().unwrap_or(no_frag);
    let lower = path_part.to_ascii_lowercase();
    lower.ends_with(".m3u8") || lower.ends_with(".mpd")
}

fn url_origin(url: &str) -> Option<String> {
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    let rest = &url[scheme_end + 3..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{authority}/"))
}

fn short_display_url(url: &str) -> String {
    if url.chars().count() > 64 {
        let s: String = url.chars().take(61).collect();
        format!("{s}...")
    } else {
        url.to_string()
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_form_field(body: &str, key: &str) -> Option<String> {
    for pair in body.split('&') {
        let mut it = pair.splitn(2, '=');
        let k = it.next().unwrap_or("");
        let v = it.next().unwrap_or("");
        if percent_decode(k) == key {
            return Some(percent_decode(v));
        }
    }
    None
}

fn parse_json_string_literal(s: &str, start_quote: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start_quote) != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = start_quote + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    return None;
                }
                match bytes[i] {
                    b'"' => { out.push('"'); i += 1; }
                    b'\\' => { out.push('\\'); i += 1; }
                    b'/' => { out.push('/'); i += 1; }
                    b'b' => { out.push('\u{0008}'); i += 1; }
                    b'f' => { out.push('\u{000C}'); i += 1; }
                    b'n' => { out.push('\n'); i += 1; }
                    b'r' => { out.push('\r'); i += 1; }
                    b't' => { out.push('\t'); i += 1; }
                    b'u' if i + 4 < bytes.len() => {
                        let hex_str = &s[i + 1..i + 5];
                        if let Ok(code) = u32::from_str_radix(hex_str, 16) {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            }
                        }
                        i += 5;
                    }
                    other => {
                        out.push(other as char);
                        i += 1;
                    }
                }
            }
            _ => {
                let ch = s[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

fn parse_json_string_field(json: &str, key: &str) -> Option<String> {
    let bytes = json.as_bytes();
    let mut i = 0;
    let mut depth: i32 = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            b'"' => {
                let (k, next_i) = parse_json_string_literal(json, i)?;
                i = next_i;
                if depth == 1 && k == key {
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if bytes.get(i) == Some(&b':') {
                        i += 1;
                        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        if bytes.get(i) == Some(&b'"') {
                            let (val, _) = parse_json_string_literal(json, i)?;
                            return Some(val);
                        }
                        return None;
                    }
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn parse_add_payload(body: &str, content_type: &str) -> (Option<String>, Option<String>) {
    let trimmed = body.trim();
    let is_json = content_type.to_ascii_lowercase().contains("json") || trimmed.starts_with('{');
    if is_json {
        (
            parse_json_string_field(trimmed, "url"),
            parse_json_string_field(trimmed, "referer"),
        )
    } else {
        (
            parse_form_field(trimmed, "url"),
            parse_form_field(trimmed, "referer"),
        )
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Headers: Content-Type\r\n\
         Access-Control-Allow-Methods: POST, GET, OPTIONS\r\n\
         Access-Control-Allow-Private-Network: true\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_receiver_client(
    mut stream: TcpStream,
    incoming: &Arc<Mutex<Vec<IncomingStream>>>,
    referers: &Arc<Mutex<HashMap<String, String>>>,
    status: &Arc<Mutex<String>>,
    repaint_ctx: &Arc<Mutex<Option<egui::Context>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
                if buf.len() > 65_536 {
                    write_http_response(&mut stream, "431 Request Header Fields Too Large", "application/json", r#"{"ok":false,"error":"headers too large"}"#);
                    return;
                }
            }
            Err(_) => return,
        }
    };

    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or(raw_target);

    let mut content_length: usize = 0;
    let mut content_type = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            if kl == "content-length" {
                content_length = vt.parse::<usize>().unwrap_or(0);
            } else if kl == "content-type" {
                content_type = vt.to_string();
            }
        }
    }

    if method.eq_ignore_ascii_case("OPTIONS") {
        write_http_response(&mut stream, "204 No Content", "text/plain", "");
        return;
    }

    if method.eq_ignore_ascii_case("GET") && matches!(path, "/" | "/status" | "/ping") {
        write_http_response(&mut stream, "200 OK", "application/json", r#"{"ok":true,"app":"yt-dlp-studio"}"#);
        return;
    }

    if method.eq_ignore_ascii_case("POST") && path == "/add" {
        if content_length > 1_048_576 {
            write_http_response(&mut stream, "413 Payload Too Large", "application/json", r#"{"ok":false,"error":"payload too large"}"#);
            return;
        }
        let mut body_bytes = buf[header_end..].to_vec();
        while body_bytes.len() < content_length {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => body_bytes.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        if body_bytes.len() > content_length && content_length > 0 {
            body_bytes.truncate(content_length);
        }
        let body = String::from_utf8_lossy(&body_bytes);
        let (raw_url, raw_ref) = parse_add_payload(&body, &content_type);
        let Some(url) = raw_url.as_deref().and_then(sanitize_http_url) else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "application/json",
                r#"{"ok":false,"error":"missing or invalid url"}"#,
            );
            return;
        };
        let referer = raw_ref.as_deref().and_then(sanitize_http_url);

        if let Some(ref r) = referer {
            referers.lock().unwrap().insert(url.clone(), r.clone());
        }
        incoming.lock().unwrap().push(IncomingStream {
            url: url.clone(),
            referer: referer.clone(),
        });
        *status.lock().unwrap() = format!("Received stream from browser: {}", short_display_url(&url));
        if let Some(ctx) = repaint_ctx.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
        let resp_body = format!(r#"{{"ok":true,"url":"{}"}}"#, json_escape(&url));
        write_http_response(&mut stream, "200 OK", "application/json", &resp_body);
        return;
    }

    write_http_response(&mut stream, "404 Not Found", "application/json", r#"{"ok":false,"error":"not found"}"#);
}

fn start_stream_receiver(
    incoming: Arc<Mutex<Vec<IncomingStream>>>,
    referers: Arc<Mutex<HashMap<String, String>>>,
    status: Arc<Mutex<String>>,
    repaint_ctx: Arc<Mutex<Option<egui::Context>>>,
) {
    std::thread::spawn(move || match TcpListener::bind(STREAM_RECEIVER_ADDR) {
        Ok(listener) => {
            for conn in listener.incoming() {
                if let Ok(stream) = conn {
                    let inc = incoming.clone();
                    let refs = referers.clone();
                    let st = status.clone();
                    let rc = repaint_ctx.clone();
                    std::thread::spawn(move || {
                        handle_receiver_client(stream, &inc, &refs, &st, &rc);
                    });
                }
            }
        }
        Err(e) => {
            *status.lock().unwrap() = format!("Stream receiver ({STREAM_RECEIVER_ADDR}) unavailable: {e}");
        }
    });
}

fn resolve_firefox_profile() -> Option<String> {
    let home = std::env::var("HOME").ok()?;
    for rel in [
        ".var/app/org.mozilla.firefox/.mozilla/firefox",
        ".mozilla/firefox",
    ] {
        let p = PathBuf::from(&home).join(rel);
        if p.is_dir() {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

fn extract_manifest_urls(text: &str) -> Vec<String> {
    let normalized = text
        .replace("\\/", "/")
        .replace("\\u002F", "/")
        .replace("\\u002f", "/")
        .replace("\\u003A", ":")
        .replace("\\u003a", ":")
        .replace("\\u0026", "&")
        .replace("&amp;", "&");
    let lower = normalized.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut pos = 0;

    while pos < bytes.len() {
        let next_http = lower[pos..].find("http://").map(|i| pos + i);
        let next_https = lower[pos..].find("https://").map(|i| pos + i);
        let start = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let mut end = start;
        while end < normalized.len() {
            let b = normalized.as_bytes()[end];
            if b.is_ascii_whitespace()
                || matches!(
                    b,
                    b'"' | b'\'' | b'<' | b'>' | b'\\' | b')' | b']' | b'}' | b','
                )
            {
                break;
            }
            end += 1;
        }
        let mut cand = normalized[start..end].trim_end_matches(['.', ';', ',']);
        if cand.contains('`') {
            cand = cand.split('`').next().unwrap_or(cand);
        }
        if let Some(clean) = sanitize_http_url(cand) {
            if is_manifest_url(&clean) && seen.insert(clean.clone()) {
                found.push(clean);
            }
        }
        pos = end.max(start + 7);
    }
    found
}

fn run_command_with_timeout(cmd: &mut Command, timeout: Duration) -> Option<Output> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let status = child.wait().ok()?;
                    let out = out_handle.join().unwrap_or_default();
                    let err = err_handle.join().unwrap_or_default();
                    return Some(Output {
                        status,
                        stdout: out,
                        stderr: err,
                    });
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(_) => return None,
        }
    };
    let out = out_handle.join().unwrap_or_default();
    let err = err_handle.join().unwrap_or_default();
    Some(Output {
        status,
        stdout: out,
        stderr: err,
    })
}

fn command_exists(bin: &str, args: &[&str]) -> bool {
    let mut cmd = Command::new(bin);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    cmd.args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    run_command_with_timeout(&mut cmd, Duration::from_secs(5))
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn sniff_with_ytdlp(ytdlp_bin: &PathBuf, page_url: &str) -> Vec<String> {
    let mut cmd = Command::new(ytdlp_bin);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    let ff_arg = resolve_firefox_profile()
        .map(|p| format!("firefox:{p}"))
        .unwrap_or_else(|| "firefox".to_string());
    cmd.arg("--dump-single-json")
        .arg("--no-playlist")
        .arg("--cookies-from-browser")
        .arg(ff_arg)
        .arg("--")
        .arg(page_url);
    if let Some(out) = run_command_with_timeout(&mut cmd, Duration::from_secs(25)) {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            return extract_manifest_urls(&txt);
        }
    }
    Vec::new()
}

fn sniff_with_playwright(page_url: &str) -> Vec<String> {
    let py = if command_exists("python3", &["-c", "import playwright.sync_api"]) {
        "python3"
    } else if command_exists("python", &["-c", "import playwright.sync_api"]) {
        "python"
    } else {
        return Vec::new();
    };
    let script = r#"
import json, re, sys
from playwright.sync_api import sync_playwright
url = sys.argv[1]
found = []
def add(u):
    if not u:
        return
    p = u.split('#', 1)[0].split('?', 1)[0].lower()
    if (p.endswith('.m3u8') or p.endswith('.mpd')) and u not in found:
        found.append(u)
with sync_playwright() as p:
    b = p.chromium.launch(headless=True)
    ctx = b.new_context(user_agent="Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0")
    page = ctx.new_page()
    page.on("request", lambda req: add(req.url))
    page.on("response", lambda res: add(res.url))
    try:
        page.goto(url, wait_until="networkidle", timeout=15000)
    except Exception:
        pass
    try:
        html = page.content()
        for m in re.findall(r'https?://[^\s"\'<>\\)\]]+\.(?:m3u8|mpd)(?:\?[^\s"\'<>\\)\]]*)?', html, re.I):
            add(m)
    except Exception:
        pass
    b.close()
print(json.dumps(found))
"#;
    let mut cmd = Command::new(py);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    cmd.arg("-c").arg(script).arg(page_url);
    if let Some(out) = run_command_with_timeout(&mut cmd, Duration::from_secs(25)) {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            return extract_manifest_urls(&txt);
        }
    }
    Vec::new()
}

fn sniff_with_headless_browser(page_url: &str) -> Vec<String> {
    let ts = now_unix_secs();
    let netlog_path = std::env::temp_dir().join(format!("ytdlp_studio_netlog_{ts}.json"));
    let netlog_arg = format!("--log-net-log={}", netlog_path.display());
    let ua_arg = format!("--user-agent={FIREFOX_UA}");

    let chromium_candidates: Vec<(&str, Vec<&str>)> = vec![
        ("chromium", vec![]),
        ("google-chrome", vec![]),
        ("chromium-browser", vec![]),
    ];

    let mut chosen: Option<(&str, Vec<&str>)> = None;
    for (bin, pre_args) in chromium_candidates {
        if command_exists(bin, &["--version"]) {
            chosen = Some((bin, pre_args));
            break;
        }
    }
    if chosen.is_none() && command_exists("flatpak", &["info", "org.chromium.Chromium"]) {
        chosen = Some(("flatpak", vec!["run", "org.chromium.Chromium"]));
    }

    if let Some((bin, pre_args)) = chosen {
        let mut cmd = Command::new(bin);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        for a in pre_args {
            cmd.arg(a);
        }
        cmd.arg("--headless=new")
            .arg("--disable-gpu")
            .arg("--no-sandbox")
            .arg("--dump-dom")
            .arg("--virtual-time-budget=8000")
            .arg(&netlog_arg)
            .arg(&ua_arg)
            .arg(page_url);
        let out = run_command_with_timeout(&mut cmd, Duration::from_secs(20));
        let mut combined = String::new();
        if let Some(o) = out {
            combined.push_str(&String::from_utf8_lossy(&o.stdout));
        }
        if let Ok(log_txt) = std::fs::read_to_string(&netlog_path) {
            combined.push('\n');
            combined.push_str(&log_txt);
        }
        let _ = std::fs::remove_file(&netlog_path);
        let urls = extract_manifest_urls(&combined);
        if !urls.is_empty() {
            return urls;
        }
    }

    if command_exists("firefox", &["--version"]) {
        let moz_log_base = std::env::temp_dir().join(format!("ytdlp_studio_ff_{ts}.log"));
        let shot_path = std::env::temp_dir().join(format!("ytdlp_studio_ff_{ts}.png"));
        let mut cmd = Command::new("firefox");
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        cmd.env("MOZ_LOG", "nsHttp:3")
            .env("MOZ_LOG_FILE", &moz_log_base)
            .arg("--headless")
            .arg("--screenshot")
            .arg(&shot_path)
            .arg(page_url);
        let _ = run_command_with_timeout(&mut cmd, Duration::from_secs(18));
        let mut combined = String::new();
        if let Some(parent) = moz_log_base.parent() {
            let prefix = moz_log_base
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    if fname.starts_with(&prefix) {
                        if let Ok(txt) = std::fs::read_to_string(entry.path()) {
                            combined.push_str(&txt);
                        }
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
        let _ = std::fs::remove_file(&shot_path);
        let urls = extract_manifest_urls(&combined);
        if !urls.is_empty() {
            return urls;
        }
    }

    Vec::new()
}

fn sniff_with_html_fetch(page_url: &str) -> Vec<String> {
    let agent = ureq::AgentBuilder::new()
        .redirects(8)
        .timeout(Duration::from_secs(12))
        .build();
    let Ok(resp) = agent
        .get(page_url)
        .set("User-Agent", FIREFOX_UA)
        .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .call()
    else {
        return Vec::new();
    };
    let mut body = String::new();
    let _ = resp.into_reader().take(4 * 1024 * 1024).read_to_string(&mut body);
    extract_manifest_urls(&body)
}

fn sniff_single_page(ytdlp_bin: &PathBuf, page_url: &str) -> Vec<String> {
    let mut manifests = sniff_with_ytdlp(ytdlp_bin, page_url);
    if !manifests.is_empty() {
        return manifests;
    }
    manifests = sniff_with_playwright(page_url);
    if !manifests.is_empty() {
        return manifests;
    }
    manifests = sniff_with_headless_browser(page_url);
    if !manifests.is_empty() {
        return manifests;
    }
    sniff_with_html_fetch(page_url)
}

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
    referers: Arc<Mutex<HashMap<String, String>>>,
    incoming_streams: Arc<Mutex<Vec<IncomingStream>>>,
    sniff_results: Arc<Mutex<Vec<SniffResult>>>,
    repaint_ctx: Arc<Mutex<Option<egui::Context>>>,
}

impl Default for StudioApp {
    fn default() -> Self {
        let busy = Arc::new(Mutex::new(false));
        let progress = Arc::new(Mutex::new(0.0));
        let status = Arc::new(Mutex::new(
            "Ready — 360p AV1+Opus Video • Listening on 127.0.0.1:17420".into(),
        ));
        let referers = Arc::new(Mutex::new(HashMap::new()));
        let incoming_streams = Arc::new(Mutex::new(Vec::new()));
        let sniff_results = Arc::new(Mutex::new(Vec::new()));
        let repaint_ctx = Arc::new(Mutex::new(None));

        start_stream_receiver(
            incoming_streams.clone(),
            referers.clone(),
            status.clone(),
            repaint_ctx.clone(),
        );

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
            referers,
            incoming_streams,
            sniff_results,
            repaint_ctx,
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
            3 => { self.res_idx = 6; self.codec_idx = 0; self.cont_idx = 0; self.vr_idx = 0; self.mp3_mode = false; }
            4 => { self.res_idx = 7; self.codec_idx = 4; self.cont_idx = 3; self.vr_idx = 0; self.mp3_mode = true; }
            5 => { self.res_idx = 7; self.codec_idx = 5; self.cont_idx = 4; self.vr_idx = 0; self.mp3_mode = false; }
            6 => { self.res_idx = 5; self.codec_idx = 2; self.cont_idx = 1; self.vr_idx = 1; self.mp3_mode = false; }
            7 => { self.res_idx = 5; self.codec_idx = 2; self.cont_idx = 1; self.vr_idx = 3; self.mp3_mode = false; }
            8 => { self.res_idx = 5; self.codec_idx = 2; self.cont_idx = 1; self.vr_idx = 4; self.mp3_mode = false; }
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
        let referers_map = self.referers.lock().unwrap().clone();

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
                        6 => ("bv*+ba/b", ""),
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
                let ref_hdr = referers_map
                    .get(url)
                    .cloned()
                    .or_else(|| {
                        if is_manifest_url(url) {
                            url_origin(url)
                        } else {
                            None
                        }
                    });
                if let Some(referer) = ref_hdr {
                    if let Some(clean_ref) = sanitize_http_url(&referer) {
                        cmd.arg("--add-header").arg(format!("Referer: {clean_ref}"));
                    }
                }
                cmd.arg("--").arg(url).stdout(Stdio::piped()).stderr(Stdio::piped());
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

    fn start_sniff(&self) {
        let urls: Vec<String> = self
            .urls_text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| sanitize_http_url(l).is_some() && !is_manifest_url(l))
            .collect();
        if urls.is_empty() {
            *self.status.lock().unwrap() =
                "Paste at least one webpage URL (non-.m3u8/.mpd) to sniff.".into();
            return;
        }
        *self.busy.lock().unwrap() = true;
        *self.progress.lock().unwrap() = 0.1;

        let ytdlp_bin = find_tool("yt-dlp");
        let busy = self.busy.clone();
        let progress = self.progress.clone();
        let status = self.status.clone();
        let referers = self.referers.clone();
        let sniff_results = self.sniff_results.clone();
        let repaint_ctx = self.repaint_ctx.clone();

        std::thread::spawn(move || {
            let total = urls.len();
            let mut total_found = 0usize;
            for (i, page_url) in urls.iter().enumerate() {
                *progress.lock().unwrap() = (i as f32) / (total.max(1) as f32);
                *status.lock().unwrap() = format!(
                    "[{}/{}] Sniffing {}...",
                    i + 1,
                    total,
                    short_display_url(page_url)
                );
                if let Some(ctx) = repaint_ctx.lock().unwrap().as_ref() {
                    ctx.request_repaint();
                }
                let found = sniff_single_page(&ytdlp_bin, page_url);
                if !found.is_empty() {
                    let mut ref_guard = referers.lock().unwrap();
                    for m in &found {
                        ref_guard.insert(m.clone(), page_url.clone());
                    }
                    drop(ref_guard);
                    total_found += found.len();
                    sniff_results.lock().unwrap().push(SniffResult {
                        page_url: page_url.clone(),
                        manifests: found,
                    });
                }
            }
            *progress.lock().unwrap() = 1.0;
            *status.lock().unwrap() = if total_found > 0 {
                format!(
                    "Sniffed {total_found} stream URL(s) from {total} page(s) (Referer saved)."
                )
            } else {
                "No .m3u8/.mpd streams found — try playing the video with the Tampermonkey Stream Catcher.".into()
            };
            *busy.lock().unwrap() = false;
            if let Some(ctx) = repaint_ctx.lock().unwrap().as_ref() {
                ctx.request_repaint();
            }
        });
    }

    fn drain_background_urls(&mut self) {
        let incoming: Vec<IncomingStream> = {
            let mut q = self.incoming_streams.lock().unwrap();
            std::mem::take(&mut *q)
        };
        if !incoming.is_empty() {
            let mut lines: Vec<String> = self
                .urls_text
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect();
            let mut existing: HashSet<String> = lines.iter().cloned().collect();
            let mut added = 0usize;
            for item in incoming {
                if let Some(ref r) = item.referer {
                    self.referers.lock().unwrap().insert(item.url.clone(), r.clone());
                }
                if existing.insert(item.url.clone()) {
                    lines.push(item.url.clone());
                    added += 1;
                } else {
                    *self.status.lock().unwrap() = format!(
                        "Stream already in queue (Referer updated): {}",
                        short_display_url(&item.url)
                    );
                }
            }
            if added > 0 {
                self.urls_text = lines.join("\n");
            }
        }

        let results: Vec<SniffResult> = {
            let mut q = self.sniff_results.lock().unwrap();
            std::mem::take(&mut *q)
        };
        if !results.is_empty() {
            let mut replace_map: HashMap<String, Vec<String>> = HashMap::new();
            for res in results {
                replace_map.insert(res.page_url, res.manifests);
            }
            let mut out_lines: Vec<String> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for line in self.urls_text.lines().map(|l| l.trim()) {
                if line.is_empty() {
                    continue;
                }
                if let Some(manifests) = replace_map.remove(line) {
                    for m in manifests {
                        if seen.insert(m.clone()) {
                            out_lines.push(m);
                        }
                    }
                } else if seen.insert(line.to_string()) {
                    out_lines.push(line.to_string());
                }
            }
            for (_page, manifests) in replace_map {
                for m in manifests {
                    if seen.insert(m.clone()) {
                        out_lines.push(m);
                    }
                }
            }
            self.urls_text = out_lines.join("\n");
        }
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
        {
            let mut rc = self.repaint_ctx.lock().unwrap();
            if rc.is_none() {
                *rc = Some(ctx.clone());
            }
        }
        self.drain_background_urls();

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
                        } else {
                            match self.res_idx {
                                0 => "Mode: Video (240p)",
                                1 => "Mode: Video (360p)",
                                2 => "Mode: Video (480p)",
                                3 => "Mode: Video (720p)",
                                4 => "Mode: Video (1080p)",
                                5 => "Mode: Video (2160p)",
                                6 => "Mode: Video (Native)",
                                _ => "Mode: Audio Only",
                            }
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
                        if ui.add_enabled(!busy, egui::Button::new("Sniff Page")).clicked() {
                            self.start_sniff();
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
                    "Native 2D — Native Resolution AV1 + Opus",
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
                            "Native (Best)",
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
