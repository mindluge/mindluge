#![allow(private_interfaces, dead_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use hound::{SampleFormat, WavSpec, WavWriter};
use image::{ImageBuffer, Rgba};
use std::f32::consts::TAU;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc, Mutex,
};

struct AtomicF32(AtomicU32);
impl AtomicF32 {
    fn new(v: f32) -> Self { Self(AtomicU32::new(v.to_bits())) }
    fn load(&self) -> f32 { f32::from_bits(self.0.load(Ordering::Relaxed)) }
    fn store(&self, v: f32) { self.0.store(v.to_bits(), Ordering::Relaxed); }
}

pub struct SynthParams {
    pub playing: AtomicBool,
    pub base_hz: AtomicF32,
    pub ratio_x: AtomicF32,
    pub ratio_y: AtomicF32,
    pub drift_hz: AtomicF32,
    pub damping: AtomicF32,
    pub warmth: AtomicF32,
    pub drone_level: AtomicF32,
    pub master_vol: AtomicF32,
    pub voice2_active: AtomicBool,
    pub voice2_ratio: AtomicF32,
    pub voice2_shimmer: AtomicF32,
    pub loop_voices: Mutex<Vec<Vec<(f32, f32)>>>,
}

pub struct DspState {
    pub ph_x1: f32,
    pub ph_x2: f32,
    pub ph_y1: f32,
    pub ph_y2: f32,
    pub ph_drone0: f32,
    pub ph_drone5: f32,
    pub ph_v2: f32,
    pub v2_env: f32,
    pub v2_ratio_smooth: f32,
    pub loop_phases: [f32; 6],
    pub loop_pos: f32,
    pub drift_acc: f32,
}

impl DspState {
    pub fn new() -> Self {
        Self { ph_x1: 0.0, ph_x2: 0.7, ph_y1: 1.57, ph_y2: 2.3, ph_drone0: 0.0, ph_drone5: 0.0, ph_v2: 0.0, v2_env: 0.0, v2_ratio_smooth: 1.5, loop_phases: [0.0; 6], loop_pos: 0.0, drift_acc: 0.0 }
    }

    pub fn next_stereo(&mut self, sr: f32, p: &SynthParams) -> (f32, f32) {
        if !p.playing.load(Ordering::Relaxed) {
            return (0.0, 0.0);
        }
        let base = p.base_hz.load();
        let rx = p.ratio_x.load();
        let ry = p.ratio_y.load();
        let drift = p.drift_hz.load();
        let warmth = p.warmth.load();
        let dvol = p.drone_level.load();
        let master = p.master_vol.load();

        self.drift_acc = (self.drift_acc + TAU * (drift.abs().max(0.001) * 0.05) / sr) % TAU;
        let mod_offset = self.drift_acc.sin() * drift;

        let fx1 = base;
        let fx2 = base * rx + mod_offset;
        let fy1 = base * ry;
        let fy2 = base * (ry * 0.5) - mod_offset * 0.7;

        self.ph_x1 = (self.ph_x1 + TAU * fx1 / sr) % TAU;
        self.ph_x2 = (self.ph_x2 + TAU * fx2 / sr) % TAU;
        self.ph_y1 = (self.ph_y1 + TAU * fy1 / sr) % TAU;
        self.ph_y2 = (self.ph_y2 + TAU * fy2 / sr) % TAU;

        self.ph_drone0 = (self.ph_drone0 + TAU * (base * 0.5) / sr) % TAU;
        self.ph_drone5 = (self.ph_drone5 + TAU * (base * 0.75) / sr) % TAU;

        let target_env = if p.voice2_active.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
        self.v2_env += (target_env - self.v2_env) * (12.0 / sr).min(1.0);
        let target_r2 = p.voice2_ratio.load();
        self.v2_ratio_smooth += (target_r2 - self.v2_ratio_smooth) * (60.0 / sr).min(1.0);
        self.ph_v2 = (self.ph_v2 + TAU * (base * self.v2_ratio_smooth) / sr) % TAU;
        let shim = p.voice2_shimmer.load();
        let v2_sig = (self.ph_v2.sin() * 0.72 + (self.ph_v2 * 2.0).sin() * (0.15 + shim * 0.35) + (self.ph_v2 * 3.0).sin() * shim * 0.18) * self.v2_env * 0.52;
        let pan_r = (0.35 + shim * 0.45).clamp(0.15, 0.85);
        let pan_l = 1.0 - pan_r;

        let osc_l = self.ph_x1.sin() * 0.52 + self.ph_x2.sin() * 0.34 + (self.ph_x1 * 2.0).sin() * warmth * 0.22;
        let osc_r = self.ph_y1.sin() * 0.52 + self.ph_y2.sin() * 0.34 + (self.ph_y1 * 2.0).sin() * warmth * 0.22;
        let drone = (self.ph_drone0.sin() * 0.65 + self.ph_drone5.sin() * 0.35) * dvol;

        self.loop_pos += 1.0 / sr;
        let mut loop_l = 0.0_f32;
        let mut loop_r = 0.0_f32;
        if let Ok(loops) = p.loop_voices.try_lock() {
            let count = loops.len().min(6);
            if count > 0 {
                let norm = 0.34 / (count as f32).sqrt();
                for idx in 0..count {
                    let stroke = &loops[idx];
                    if stroke.is_empty() { continue; }
                    let speed = 0.28 + (idx as f32) * 0.045;
                    let u = ((self.loop_pos * speed) % 1.0) * (stroke.len() - 1) as f32;
                    let i0 = u.floor() as usize;
                    let i1 = (i0 + 1).min(stroke.len() - 1);
                    let f = u - i0 as f32;
                    let ratio_l = stroke[i0].0 * (1.0 - f) + stroke[i1].0 * f;
                    let shim_l = stroke[i0].1 * (1.0 - f) + stroke[i1].1 * f;
                    self.loop_phases[idx] = (self.loop_phases[idx] + TAU * (base * ratio_l) / sr) % TAU;
                    let ph = self.loop_phases[idx];
                    let sig = (ph.sin() * 0.72 + (ph * 2.0).sin() * (0.14 + shim_l * 0.3) + (ph * 3.0).sin() * shim_l * 0.14) * norm;
                    let pr = (0.2 + 0.6 * ((idx as f32 * 0.37 + shim_l * 0.5) % 1.0)).clamp(0.15, 0.85);
                    loop_l += sig * (1.0 - pr);
                    loop_r += sig * pr;
                }
            }
        }

        let l = ((osc_l * 0.8 + osc_r * 0.2 + drone + v2_sig * pan_l + loop_l) * master).clamp(-0.96, 0.96);
        let r = ((osc_r * 0.8 + osc_l * 0.2 + drone + v2_sig * pan_r + loop_r) * master).clamp(-0.96, 0.96);
        (l, r)
    }
}

fn timestamp_tag() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let s = secs % 86400;
        let (hh, mm, ss) = (s / 3600, (s % 3600) / 60, s % 60);
        let days = secs / 86400;
        format!("D{days}_{hh:02}{mm:02}{ss:02}")
    }
    #[cfg(target_arch = "wasm32")]
    {
        let d = js_sys::Date::new_0();
        format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            d.get_full_year(),
            d.get_month() + 1,
            d.get_date(),
            d.get_hours(),
            d.get_minutes(),
            d.get_seconds()
        )
    }
}

fn encode_wav_bytes(samples: &[(f32, f32)], sr: u32) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    let spec = WavSpec { channels: 2, sample_rate: sr, bits_per_sample: 16, sample_format: SampleFormat::Int };
    if let Ok(mut w) = WavWriter::new(&mut cursor, spec) {
        for &(l, r) in samples {
            let _ = w.write_sample((l.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
            let _ = w.write_sample((r.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
        }
        let _ = w.finalize();
    }
    cursor.into_inner()
}

fn save_bytes_file(filename: &str, mime: &str, bytes: &[u8]) -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = mime;
        let dir = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .map(|h| std::path::PathBuf::from(h).join("Desktop"))
            .unwrap_or_else(|_| std::path::PathBuf::from("."));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(filename);
        match std::fs::write(&path, bytes) {
            Ok(_) => format!("Saved: {}", path.display()),
            Err(e) => format!("Save error: {e}"),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let arr = js_sys::Uint8Array::from(bytes);
        let parts = js_sys::Array::new();
        parts.push(&arr.buffer());
        let opts = web_sys::BlobPropertyBag::new();
        opts.set_type(mime);
        if let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts) {
            if let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) {
                if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                    if let Ok(el) = doc.create_element("a") {
                        if let Ok(a) = el.dyn_into::<web_sys::HtmlAnchorElement>() {
                            a.set_href(&url);
                            a.set_download(filename);
                            a.click();
                            let _ = web_sys::Url::revoke_object_url(&url);
                            return format!("Downloaded: {filename}");
                        }
                    }
                }
            }
        }
        "Browser download failed".to_string()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ColorTheme {
    PhosphorCyan,
    AmberOscilloscope,
    LotusViolet,
    EmeraldZen,
}

impl ColorTheme {
    const ALL: (Self, Self, Self, Self) = (
        Self::PhosphorCyan,
        Self::AmberOscilloscope,
        Self::LotusViolet,
        Self::EmeraldZen,
    );
    fn label(self) -> &'static str {
        match self {
            Self::PhosphorCyan => "Phosphor Cyan",
            Self::AmberOscilloscope => "Amber Scope",
            Self::LotusViolet => "Lotus Violet",
            Self::EmeraldZen => "Emerald Zen",
        }
    }
    fn stroke_rgb(self) -> (u8, u8, u8) {
        match self {
            Self::PhosphorCyan => (72, 235, 255),
            Self::AmberOscilloscope => (255, 185, 55),
            Self::LotusViolet => (210, 140, 255),
            Self::EmeraldZen => (95, 245, 165),
        }
    }
    fn voice2_rgb(self) -> (u8, u8, u8) {
        match self {
            Self::PhosphorCyan => (255, 165, 95),
            Self::AmberOscilloscope => (110, 230, 255),
            Self::LotusViolet => (120, 255, 210),
            Self::EmeraldZen => (255, 210, 110),
        }
    }
}

struct HarmonographApp {
    params: Arc<SynthParams>,
    rec_active: Arc<AtomicBool>,
    rec_buf: Arc<Mutex<Vec<(f32, f32)>>>,
    sample_rate: u32,
    playing: bool,
    recording: bool,
    base_hz: f32,
    ratio_x: f32,
    ratio_y: f32,
    drift_hz: f32,
    damping: f32,
    warmth: f32,
    drone_level: f32,
    master_vol: f32,
    trail_steps: usize,
    sim_time: f32,
    touch_x: f32,
    touch_y: f32,
    touch_energy: f32,
    touch_pos: Option<egui::Pos2>,
    draw_trail: Vec<(f32, f32, f32, bool)>,
    theme: ColorTheme,
    status: String,
    #[cfg(not(target_arch = "wasm32"))]
    _stream: cpal::Stream,
    #[cfg(target_arch = "wasm32")]
    _web_audio: Option<(
        web_sys::AudioContext,
        web_sys::ScriptProcessorNode,
        wasm_bindgen::closure::Closure<dyn FnMut(web_sys::AudioProcessingEvent)>,
    )>,
}

impl HarmonographApp {
    fn new() -> Self {
        let params = Arc::new(SynthParams {
            playing: AtomicBool::new(true),
            base_hz: AtomicF32::new(144.0),
            ratio_x: AtomicF32::new(1.5),
            ratio_y: AtomicF32::new(1.25),
            drift_hz: AtomicF32::new(0.22),
            damping: AtomicF32::new(0.018),
            warmth: AtomicF32::new(0.28),
            drone_level: AtomicF32::new(0.18),
            master_vol: AtomicF32::new(0.38),
            voice2_active: AtomicBool::new(false),
            voice2_ratio: AtomicF32::new(1.5),
            voice2_shimmer: AtomicF32::new(0.3),
            loop_voices: Mutex::new(Vec::new()),
        });
        let rec_active = Arc::new(AtomicBool::new(false));
        let rec_buf = Arc::new(Mutex::new(Vec::with_capacity(44100 * 30)));

        #[cfg(not(target_arch = "wasm32"))]
        let (sample_rate, _stream) = {
            use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
            let device = cpal::default_host().default_output_device().expect("No audio output");
            let config = device.default_output_config().expect("No audio config");
            let sr = config.sample_rate().0;
            let ch = config.channels() as usize;
            let p_cb = Arc::clone(&params);
            let r_flag = Arc::clone(&rec_active);
            let r_buf = Arc::clone(&rec_buf);
            let mut dsp = DspState::new();
            let stream = device
                .build_output_stream(
                    &config.into(),
                    move |data: &mut [f32], _| {
                        let mut guard = if r_flag.load(Ordering::Relaxed) { r_buf.try_lock().ok() } else { None };
                        for frame in data.chunks_mut(ch) {
                            let (l, r) = dsp.next_stereo(sr as f32, &p_cb);
                            if let Some(ref mut vec) = guard {
                                vec.push((l, r));
                            }
                            if ch >= 2 {
                                frame[0] = l;
                                frame[1] = r;
                                frame[2..].fill(0.0);
                            } else {
                                frame[0] = (l + r) * 0.5;
                            }
                        }
                    },

                    |e| eprintln!("Audio error: {e}"),
                    None,
                )
                .expect("Stream failed");
            stream.play().expect("Play failed");
            (sr, stream)
        };

        #[cfg(target_arch = "wasm32")]
        let (sample_rate, _web_audio) = {
            use wasm_bindgen::closure::Closure;
            use wasm_bindgen::JsCast;
            let mut sr = 44100u32;
            let mut handle = None;
            if let Ok(ctx) = web_sys::AudioContext::new() {
                sr = ctx.sample_rate() as u32;
                if let Ok(node) = ctx.create_script_processor_with_buffer_size_and_number_of_input_channels_and_number_of_output_channels(1024, 0, 2) {
                    let p_cb = Arc::clone(&params);
                    let r_flag = Arc::clone(&rec_active);
                    let r_buf = Arc::clone(&rec_buf);
                    let mut dsp = DspState::new();
                    let cb = Closure::wrap(Box::new(move |ev: web_sys::AudioProcessingEvent| {
                        if let Ok(out) = ev.output_buffer() {
                            let len = out.length() as usize;
                            let mut left = vec![0.0f32; len];
                            let mut right = vec![0.0f32; len];
                            let mut guard = if r_flag.load(Ordering::Relaxed) { r_buf.try_lock().ok() } else { None };
                            for i in 0..len {
                                let (l, r) = dsp.next_stereo(sr as f32, &p_cb);
                                left[i] = l;
                                right[i] = r;
                                if let Some(ref mut vec) = guard {
                                    vec.push((l, r));
                                }
                            }
                            let _ = out.copy_to_channel(&left, 0);
                            let _ = out.copy_to_channel(&right, 1);
                        }
                    }) as Box<dyn FnMut(_)>);
                    node.set_onaudioprocess(Some(cb.as_ref().unchecked_ref()));
                    let _ = node.connect_with_audio_node(&ctx.destination());
                    handle = Some((ctx, node, cb));
                }
            }
            (sr, handle)
        };

        Self {
            params,
            rec_active,
            rec_buf,
            sample_rate,
            playing: true,
            recording: false,
            base_hz: 144.0,
            ratio_x: 1.5,
            ratio_y: 1.25,
            drift_hz: 0.22,
            damping: 0.018,
            warmth: 0.28,
            drone_level: 0.18,
            master_vol: 0.38,
            trail_steps: 2200,
            sim_time: 0.0,
            touch_x: 0.0,
            touch_y: 0.0,
            touch_energy: 0.0,
            touch_pos: None,
            draw_trail: Vec::with_capacity(650),
            theme: ColorTheme::PhosphorCyan,
            status: "Ready — click canvas or Play to listen".to_string(),
            #[cfg(not(target_arch = "wasm32"))]
            _stream,
            #[cfg(target_arch = "wasm32")]
            _web_audio,
        }
    }

    fn eval_curve_points(&self, w: f32, h: f32) -> Vec<(f32, f32, f32)> {
        let cx = w * 0.5;
        let cy = h * 0.5;
        let rad = w.min(h) * 0.42;
        let mut pts = Vec::with_capacity(self.trail_steps);
        let dt = 0.011;
        let t0 = self.sim_time;
        let drift_phase = (t0 * 0.35).sin() * self.drift_hz * 0.45 + self.touch_x * self.touch_energy * 1.4;
        let y_warp = self.touch_y * self.touch_energy * 1.4;
        for i in 0..self.trail_steps {
            let age = i as f32 / self.trail_steps as f32;
            let t = t0 - i as f32 * dt;
            let env = (-self.damping * (i as f32 * dt * 2.4)).exp();
            let x = 0.58 * (t * 2.0 + 0.2 + y_warp * 0.5).sin() + 0.42 * (t * 2.0 * self.ratio_x + drift_phase).sin();
            let y = 0.58 * (t * 2.0 * self.ratio_y + 1.57 + drift_phase * 0.5).sin() + 0.42 * (t * self.ratio_y - y_warp).sin();
            pts.push((cx + x * rad * env, cy + y * rad * env, 1.0 - age));
        }
        pts
    }

    fn export_png(&mut self) {
        let (w, h) = (1280u32, 960u32);
        let mut img = ImageBuffer::from_pixel(w, h, Rgba([7, 11, 16, 255]));
        let pts = self.eval_curve_points(w as f32, h as f32);
        let (cr, cg, cb) = self.theme.stroke_rgb();
        for seg in pts.windows(2) {
            let ((x0, y0, a0), (x1, y1, _)) = (seg[0], seg[1]);
            let steps = ((x1 - x0).hypot(y1 - y0).ceil() as i32).max(1);
            for s in 0..=steps {
                let f = s as f32 / steps as f32;
                let px = (x0 + (x1 - x0) * f).round() as i32;
                let py = (y0 + (y1 - y0) * f).round() as i32;
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let tx = px + dx;
                        let ty = py + dy;
                        if tx >= 0 && ty >= 0 && (tx as u32) < w && (ty as u32) < h {
                            let glow = if dx == 0 && dy == 0 { 1.0 } else { 0.35 };
                            let alpha = (a0 * glow).clamp(0.0, 1.0);
                            let p = img.get_pixel_mut(tx as u32, ty as u32);
                            p.0[0] = (p.0[0] as f32 + cr as f32 * alpha).min(255.0) as u8;
                            p.0[1] = (p.0[1] as f32 + cg as f32 * alpha).min(255.0) as u8;
                            p.0[2] = (p.0[2] as f32 + cb as f32 * alpha).min(255.0) as u8;
                        }
                    }
                }
            }
        }
        let mut png_bytes = Vec::new();
        if image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).is_ok() {
            let fn_png = format!("Harmonograph_{}.png", timestamp_tag());
            self.status = save_bytes_file(&fn_png, "image/png", &png_bytes);
        }
    }
}

impl eframe::App for HarmonographApp {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        #[cfg(target_arch = "wasm32")]
        if ctx.input(|i| i.pointer.any_pressed() || !i.keys_down.is_empty()) {
            if let Some((ref audio_ctx, _, _)) = self._web_audio {
                let _ = audio_ctx.resume();
            }
        }

        if self.playing {
            self.sim_time += ctx.input(|i| i.unstable_dt).clamp(0.001, 0.05);
            ctx.request_repaint();
        }

        egui::SidePanel::right("controls").resizable(false).default_width(275.0).show(ctx, |ui| {
            ui.heading("Lissajous Harmonograph");
            ui.label("Meditative Phase & Ratio Lab");
            ui.separator();

            ui.horizontal(|ui| {
                if ui.button(if self.playing { "Pause" } else { "Play" }).clicked() {
                    self.playing = !self.playing;
                    self.params.playing.store(self.playing, Ordering::Relaxed);
                }
                if ui.button(if self.recording { "Stop & Save WAV" } else { "Record WAV" }).clicked() {
                    self.recording = !self.recording;
                    if self.recording {
                        self.rec_buf.lock().unwrap().clear();
                        self.rec_active.store(true, Ordering::Relaxed);
                        self.status = "Recording stereo audio...".to_string();
                    } else {
                        self.rec_active.store(false, Ordering::Relaxed);
                        let samples = self.rec_buf.lock().unwrap().clone();
                        let wav = encode_wav_bytes(&samples, self.sample_rate);
                        let fn_wav = format!("Harmonograph_{}.wav", timestamp_tag());
                        self.status = save_bytes_file(&fn_wav, "audio/wav", &wav);
                    }
                }
            });

            ui.horizontal(|ui| {
                if ui.button("Save Mandala PNG").clicked() {
                    self.export_png();
                }
                if ui.button("Clear Lines").clicked() {
                    self.draw_trail.clear();
                    if let Ok(mut loops) = self.params.loop_voices.lock() { loops.clear(); }
                    self.status = "Cleared drawn harmonic lines".to_string();
                }
            });

            ui.separator();
            if ui.add(egui::Slider::new(&mut self.base_hz, 60.0..=320.0).text("Root Hz")).changed() {
                self.params.base_hz.store(self.base_hz);
            }
            if ui.add(egui::Slider::new(&mut self.ratio_x, 0.5..=4.0).text("X Ratio")).changed() {
                self.params.ratio_x.store(self.ratio_x);
            }
            if ui.add(egui::Slider::new(&mut self.ratio_y, 0.5..=4.0).text("Y Ratio")).changed() {
                self.params.ratio_y.store(self.ratio_y);
            }
            if ui.add(egui::Slider::new(&mut self.drift_hz, 0.0..=2.0).text("Phase Drift")).changed() {
                self.params.drift_hz.store(self.drift_hz);
            }
            if ui.add(egui::Slider::new(&mut self.damping, 0.0..=0.08).text("Pendulum Decay")).changed() {
                self.params.damping.store(self.damping);
            }
            if ui.add(egui::Slider::new(&mut self.warmth, 0.0..=1.0).text("Harmonic Warmth")).changed() {
                self.params.warmth.store(self.warmth);
            }
            if ui.add(egui::Slider::new(&mut self.drone_level, 0.0..=0.45).text("Fifths Drone")).changed() {
                self.params.drone_level.store(self.drone_level);
            }
            if ui.add(egui::Slider::new(&mut self.master_vol, 0.0..=0.9).text("Master Vol")).changed() {
                self.params.master_vol.store(self.master_vol);
            }

            ui.separator();
            ui.label("Meditative Presets");
            let mut apply = |hz, rx, ry, drift, damp, warm, drone| {
                self.base_hz = hz; self.ratio_x = rx; self.ratio_y = ry;
                self.drift_hz = drift; self.damping = damp; self.warmth = warm; self.drone_level = drone;
                self.params.base_hz.store(hz); self.params.ratio_x.store(rx); self.params.ratio_y.store(ry);
                self.params.drift_hz.store(drift); self.params.damping.store(damp);
                self.params.warmth.store(warm); self.params.drone_level.store(drone);
            };
            if ui.button("Pythagorean Fifth (3:2)").clicked() { apply(144.0, 1.5, 1.25, 0.18, 0.015, 0.25, 0.18); }
            if ui.button("Septimal Lotus (7:4)").clicked() { apply(128.0, 1.75, 1.3333, 0.28, 0.012, 0.35, 0.22); }
            if ui.button("Gamelan Pendulum (11:8)").clicked() { apply(162.0, 1.375, 1.625, 0.42, 0.02, 0.48, 0.15); }
            if ui.button("Deep Om Drone (1:1)").clicked() { apply(108.0, 1.0, 2.0, 0.08, 0.008, 0.18, 0.30); }

            ui.separator();
            egui::ComboBox::from_label("Phosphor Theme")
                .selected_text(self.theme.label())
                .show_ui(ui, |ui| {
                    let all = ColorTheme::ALL;
                    for t in [all.0, all.1, all.2, all.3] {
                        ui.selectable_value(&mut self.theme, t, t.label());
                    }
                });

            ui.add_space(8.0);
            ui.colored_label(egui::Color32::LIGHT_BLUE, &self.status);
        });

        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(egui::Color32::from_rgb(7, 11, 16))).show(ctx, |ui| {
            let rect = ui.available_rect_before_wrap();
            let resp = ui.allocate_rect(rect, egui::Sense::click_and_drag());
            let just_started = resp.drag_started() || resp.clicked();
            if resp.is_pointer_button_down_on() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let nx = ((pos.x - rect.center().x) / (rect.width() * 0.5)).clamp(-1.5, 1.5);
                    let ny = ((pos.y - rect.center().y) / (rect.height() * 0.5)).clamp(-1.5, 1.5);
                    self.touch_x = nx;
                    self.touch_y = ny;
                    self.touch_energy = (self.touch_energy + 0.14).min(1.0);
                    self.touch_pos = Some(pos);

                    let ux = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
                    let uy = (1.0 - (pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
                    let ji = (1.0_f32, 1.125_f32, 1.25_f32, 1.3333_f32, 1.5_f32, 1.6667_f32, 1.75_f32, 2.0_f32);
                    let arr = [ji.0, ji.1, ji.2, ji.3, ji.4, ji.5, ji.6, ji.7];
                    let idx_f = ux * 7.0;
                    let i0 = (idx_f.floor() as usize).min(6);
                    let frac = idx_f - i0 as f32;
                    let ratio2 = arr[i0] * (1.0 - frac) + arr[i0 + 1] * frac;

                    self.params.voice2_active.store(true, Ordering::Relaxed);
                    self.params.voice2_ratio.store(ratio2);
                    self.params.voice2_shimmer.store(uy);
                    self.params.drift_hz.store((self.drift_hz + nx.hypot(ny) * 0.65).clamp(0.0, 2.5));

                    let connected = !just_started && self.draw_trail.last().map(|p| p.2 > 0.2).unwrap_or(false);
                    self.draw_trail.push((ux, 1.0 - uy, 1.0, connected));
                    if self.draw_trail.len() > 4000 { self.draw_trail.remove(0); }
                    ctx.request_repaint();
                }
            } else {
                if self.params.voice2_active.swap(false, Ordering::Relaxed) {
                    // Collect the most recent contiguous stroke into loop_voices
                    let mut stroke = Vec::new();
                    for pt in self.draw_trail.iter().rev() {
                        let ji_arr = [1.0_f32, 1.125, 1.25, 1.3333, 1.5, 1.6667, 1.75, 2.0];
                        let idx_f = pt.0.clamp(0.0, 1.0) * 7.0;
                        let i0 = (idx_f.floor() as usize).min(6);
                        let frac = idx_f - i0 as f32;
                        let r2 = ji_arr[i0] * (1.0 - frac) + ji_arr[i0 + 1] * frac;
                        stroke.push((r2, (1.0 - pt.1).clamp(0.0, 1.0)));
                        if !pt.3 { break; }
                    }
                    stroke.reverse();
                    if stroke.len() >= 2 {
                        if let Ok(mut loops) = self.params.loop_voices.lock() {
                            if loops.len() >= 6 { loops.remove(0); }
                            loops.push(stroke);
                        }
                    }
                }
            }
            if !resp.is_pointer_button_down_on() && self.touch_energy > 0.001 {
                self.touch_energy *= 0.965;
                if self.touch_energy < 0.005 {
                    self.touch_energy = 0.0;
                    self.touch_pos = None;
                    self.params.drift_hz.store(self.drift_hz);
                } else {
                    self.params.drift_hz.store((self.drift_hz + self.touch_x.hypot(self.touch_y) * 0.65 * self.touch_energy).clamp(0.0, 2.5));
                    ctx.request_repaint();
                }
            }

            let painter = ui.painter_at(rect);
            let pts = self.eval_curve_points(rect.width(), rect.height());
            let (cr, cg, cb) = self.theme.stroke_rgb();

            for seg in pts.windows(2) {
                let p0 = egui::pos2(rect.left() + seg[0].0, rect.top() + seg[0].1);
                let p1 = egui::pos2(rect.left() + seg[1].0, rect.top() + seg[1].1);
                let alpha = (seg[0].2 * 230.0) as u8;
                let glow_alpha = (seg[0].2 * 48.0) as u8;
                painter.line_segment(
                    [p0, p1],
                    egui::Stroke::new(5.5_f32, egui::Color32::from_rgba_unmultiplied(cr, cg, cb, glow_alpha)),
                );
                painter.line_segment(
                    [p0, p1],
                    egui::Stroke::new(1.7_f32, egui::Color32::from_rgba_unmultiplied(cr, cg, cb, alpha)),
                );
            }

            if !self.draw_trail.is_empty() {
                ctx.request_repaint();
            }
            let (v2r, v2g, v2b) = self.theme.voice2_rgb();
            for seg in self.draw_trail.windows(2) {
                if !seg[1].3 { continue; }
                let p0 = egui::pos2(rect.left() + seg[0].0 * rect.width(), rect.top() + seg[0].1 * rect.height());
                let p1 = egui::pos2(rect.left() + seg[1].0 * rect.width(), rect.top() + seg[1].1 * rect.height());
                let a = (seg[1].2 * 235.0) as u8;
                let ga = (seg[1].2 * 55.0) as u8;
                painter.line_segment([p0, p1], egui::Stroke::new(7.0_f32, egui::Color32::from_rgba_unmultiplied(v2r, v2g, v2b, ga)));
                painter.line_segment([p0, p1], egui::Stroke::new(2.2_f32, egui::Color32::from_rgba_unmultiplied(v2r, v2g, v2b, a)));
            }

            if let Some(tp) = self.touch_pos {
                let r1 = 16.0 + (1.0 - self.touch_energy) * 34.0;
                let a1 = (self.touch_energy * 160.0) as u8;
                painter.circle_stroke(tp, r1, egui::Stroke::new(1.5_f32, egui::Color32::from_rgba_unmultiplied(cr, cg, cb, a1)));
            }
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(egui::vec2(980.0, 680.0)),
        ..Default::default()
    };
    eframe::run_native("Lissajous Phase Harmonograph", opts, Box::new(|_| Ok(Box::new(HarmonographApp::new()))))
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast;
    
    wasm_bindgen_futures::spawn_local(async {
        let doc = web_sys::window().unwrap().document().unwrap();
        let canvas = doc.get_element_by_id("the_canvas_id").unwrap().dyn_into::<web_sys::HtmlCanvasElement>().unwrap();
        let _ = eframe::WebRunner::new()
            .start(canvas, eframe::WebOptions::default(), Box::new(|_| Ok(Box::new(HarmonographApp::new()))))
            .await;
    });
}
