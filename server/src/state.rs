// Общее состояние сервера: последние кадры, счётчики, кэш QR.
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::Config;

#[derive(Clone, Copy)]
pub struct Stats {
    pub frames: u64,
    pub bytes: u64,
    pub last_ts: f64,
    pub src_w: u32,
    pub src_h: u32,
    // телеметрия задержек (EMA, мс; 0 — нет данных)
    pub proc_decode_ms: f64,
    pub proc_crop_ms: f64,
    pub proc_encode_ms: f64,
    pub proc_total_ms: f64,
    pub e2e_ms: f64,
    pub cam_age_ms: f64,
}

/// EMA-сглаживание (0 — первый замер принимает значение как есть).
fn ema(cur: &mut f64, next: f64) {
    *cur = if *cur <= 0.0 { next } else { 0.8 * *cur + 0.2 * next };
}

/// Возраст кадра в момент отправки в камеру (EMA, мс).
pub fn note_cam_age(st: &AppState, age_ms: f64) {
    let mut s = st.lock();
    ema(&mut s.stats.cam_age_ms, age_ms);
}

pub struct Shared {
    pub latest_rgb: Option<Arc<Vec<u8>>>,
    pub latest_jpeg: Option<Arc<Vec<u8>>>,
    pub placeholder_rgb: Vec<u8>,
    pub placeholder_jpeg: Vec<u8>,
    pub stats: Stats,
    pub recv_fps: f64,
    /// Время последних принятых кадров (окно 3 с) — для устойчивого recv_fps:
    /// мгновенный 1/dt между кадрами скачет при пачках и нескольких клиентах.
    pub recv_ts: VecDeque<f64>,
    pub cam_frames_sent: u64,
    pub cam_active: bool,
    pub cam_error: Option<String>,
    pub qr_cache: HashMap<String, Vec<u8>>,
}

#[derive(Clone)]
pub struct AppState {
    pub shared: Arc<Mutex<Shared>>,
    pub cfg: Config,
    /// Качество JPEG потока телефон→сервер, в тысячных (0.7 -> 700):
    /// меняется на лету с телефона без перезапуска сервера.
    pub jpeg_q_ms: Arc<AtomicU32>,
    /// Счётчик id подключённых клиентов WS (для арбитража активного потока).
    pub next_client_id: Arc<AtomicU64>,
    /// Клиенты WS в порядке подключения: (id, канал роли). Первый — активный:
    /// его кадры обрабатываются, кадры резерва игнорируются (иначе при
    /// нескольких вкладках/устройствах превью и статистика «скачут»).
    /// Канал закрывается при отключении клиента.
    pub clients: Arc<Mutex<Vec<(u64, tokio::sync::mpsc::UnboundedSender<String>)>>>,
    /// Виртуальная камера: нужна, чтобы при перезапуске по запросу формата
    /// корректно закрыть очередь (состояние STOPPING) — иначе фильтр OBS/Discord
    /// остаётся с мёртвым отображением и картинка пропадает.
    pub vcam: Arc<Mutex<Option<crate::vcam::VCam>>>,
}

pub fn new(cam_w: u32, cam_h: u32) -> AppState {
    // cfg заполняется в main через set_cfg
    AppState {
        shared: Arc::new(Mutex::new(Shared {
            latest_rgb: None,
            latest_jpeg: None,
            placeholder_rgb: vec![0; (cam_w as usize) * (cam_h as usize) * 3],
            placeholder_jpeg: Vec::new(),
            stats: Stats {
                frames: 0,
                bytes: 0,
                last_ts: 0.0,
                src_w: 0,
                src_h: 0,
                proc_decode_ms: 0.0,
                proc_crop_ms: 0.0,
                proc_encode_ms: 0.0,
                proc_total_ms: 0.0,
                e2e_ms: 0.0,
                cam_age_ms: 0.0,
            },
            recv_fps: 0.0,
            recv_ts: VecDeque::new(),
            cam_frames_sent: 0,
            cam_active: false,
            cam_error: None,
            qr_cache: HashMap::new(),
        })),
        jpeg_q_ms: Arc::new(AtomicU32::new(700)),
        next_client_id: Arc::new(AtomicU64::new(0)),
        clients: Arc::new(Mutex::new(Vec::new())),
        vcam: Arc::new(Mutex::new(None)),
        cfg: Config {
            cam_w,
            cam_h,
            cam_fps: 20.0,
            jpeg_q: 0.7,
            port: 8444,
            https_port: 8443,
            lan_ip: None,
            start: std::time::Instant::now(),
        },
    }
}

impl AppState {
    pub fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap()
    }

    pub fn with_cfg(mut self, cfg: Config) -> AppState {
        self.jpeg_q_ms
            .store((cfg.jpeg_q * 1000.0).round() as u32, Ordering::Relaxed);
        self.cfg = cfg;
        self
    }
}

pub fn set_placeholder(st: &AppState, rgb: Vec<u8>, jpeg: Vec<u8>) {
    let mut s = st.lock();
    s.placeholder_rgb = rgb;
    s.placeholder_jpeg = jpeg;
}

pub fn set_cam_active(st: &AppState, active: bool) {
    let mut s = st.lock();
    s.cam_active = active;
}

pub fn set_cam_error(st: &AppState, err: &str) {
    let mut s = st.lock();
    s.cam_error = Some(err.to_string());
}

/// Обработка кадра с телефона: заголовок PCT1 (метка захвата), декод JPEG,
/// центрированная обрезка под пропорции камеры, resize, JPEG для превью,
/// счётчики, сглаженный fps и телеметрия задержек (порт handle_frame).
pub fn handle_frame(data: &[u8], st: &AppState) {
    let t_start = Instant::now();
    // Заголовок: b"PCT1" + u64 LE — метка захвата на телефоне (мс от эпохи).
    // Нет заголовка — старый формат (голый JPEG), обратная совместимость.
    let mut cap_ts_ms: Option<u64> = None;
    let jpeg_data: &[u8] = if data.len() > 12 && &data[0..4] == b"PCT1" {
        cap_ts_ms = Some(u64::from_le_bytes(data[4..12].try_into().unwrap()));
        &data[12..]
    } else {
        data
    };

    let img = match image::load_from_memory(jpeg_data) {
        Ok(i) => i.to_rgb8(),
        Err(e) => {
            crate::log(&format!("ошибка обработки кадра: {}", e));
            return;
        }
    };
    let ms_decode = t_start.elapsed().as_secs_f64() * 1000.0;

    let (sw, sh) = img.dimensions();
    let target = st.cfg.cam_w as f64 / st.cfg.cam_h as f64;
    let ratio = sw as f64 / sh as f64;
    let sub = if ratio > target {
        let nw = ((sh as f64) * target).round() as u32;
        let x0 = (sw.saturating_sub(nw)) / 2;
        image::imageops::crop_imm(&img, x0, 0, nw, sh).to_image()
    } else {
        let nh = ((sw as f64) / target).round() as u32;
        let y0 = (sh.saturating_sub(nh)) / 2;
        image::imageops::crop_imm(&img, 0, y0, sw, nh).to_image()
    };
    let fitted = image::imageops::resize(
        &sub,
        st.cfg.cam_w,
        st.cfg.cam_h,
        image::imageops::FilterType::Lanczos3,
    );
    let ms_crop = t_start.elapsed().as_secs_f64() * 1000.0 - ms_decode;
    let (fw, fh) = fitted.dimensions();
    let rgb = fitted.into_raw();
    let mut jpeg = Vec::new();
    {
        // качество превью связано с качеством потока: 0.5 -> 70, 0.7 -> 90, 0.85 -> 95
        let q = st.jpeg_q_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        let pq = (q * 100.0 + 20.0).round().clamp(60.0, 95.0) as u8;
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, pq);
        if enc
            .encode(&rgb, fw, fh, image::ExtendedColorType::Rgb8)
            .is_err()
        {
            return;
        }
    }
    let ms_encode = t_start.elapsed().as_secs_f64() * 1000.0 - ms_decode - ms_crop;
    let ms_total = t_start.elapsed().as_secs_f64() * 1000.0;

    let now = crate::now_f();
    let mut s = st.lock();
    ema(&mut s.stats.proc_decode_ms, ms_decode);
    ema(&mut s.stats.proc_crop_ms, ms_crop);
    ema(&mut s.stats.proc_encode_ms, ms_encode);
    ema(&mut s.stats.proc_total_ms, ms_total);
    // e2e: от метки захвата на телефоне до обработки на ПК. Часы устройств
    // могут расходиться — принимаем только правдоподобные значения (0..60 с).
    if let Some(ts) = cap_ts_ms {
        let e2e = now * 1000.0 - ts as f64;
        if e2e >= 0.0 && e2e < 60_000.0 {
            ema(&mut s.stats.e2e_ms, e2e);
        }
    }
    s.latest_rgb = Some(Arc::new(rgb));
    s.latest_jpeg = Some(Arc::new(jpeg));
    s.stats.frames += 1;
    s.stats.bytes += data.len() as u64;
    s.stats.last_ts = now;
    s.stats.src_w = sw;
    s.stats.src_h = sh;
    // recv_fps: число кадров за скользящее окно 3 с — устойчиво к пачкам
    s.recv_ts.push_back(now);
    while s.recv_ts.len() > 2 {
        if now - *s.recv_ts.front().unwrap() > 3.0 {
            s.recv_ts.pop_front();
        } else {
            break;
        }
    }
    if s.recv_ts.len() >= 2 {
        let span = now - *s.recv_ts.front().unwrap();
        if span > 0.0 {
            s.recv_fps = (s.recv_ts.len() - 1) as f64 / span;
        }
    }
}