// PhoneCam server — HTTP/HTTPS-сервер, приём кадров с телефона по WebSocket,
// виртуальная камера OBS через разделяемую память, QR-код, MJPEG-превью.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cert;
mod lanip;
mod placeholder;
mod state;
mod vcam;
mod web;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{HTTP_PORT, HTTPS_PORT};

mod win32;

/// Секунды от эпохи UNIX (для last_ts, как в python-версии).
pub fn now_f() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Журнал: файл server.log рядом с exe (как в python-версии).
pub fn log(msg: &str) {
    let line = format!("[{}] {}", win32::hms(), msg);
    let path = common::exe_dir().join("server.log");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{}", line);
    }
}

#[derive(Clone)]
pub struct Config {
    pub cam_w: u32,
    pub cam_h: u32,
    pub cam_fps: f64,
    /// Целевое качество JPEG потока телефон→сервер (0.3–0.95);
    /// передаётся странице телефона через /config.
    pub jpeg_q: f64,
    pub port: u16,
    pub https_port: u16,
    pub lan_ip: Option<String>,
    pub start: Instant,
}

fn env_num<T: std::str::FromStr>(key: &str, def: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<T>().ok())
        .unwrap_or(def)
}

#[tokio::main]
async fn main() {
    let base = common::exe_dir();
    // чистый журнал при старте
    let _ = std::fs::File::create(base.join("server.log"));

    let cfg = Config {
        cam_w: env_num("CAM_W", 1280u32),
        cam_h: env_num("CAM_H", 720u32),
        cam_fps: env_num("CAM_FPS", 20f64),
        jpeg_q: env_num("CAM_JPEG_Q", 0.7f64).clamp(0.3, 0.95),
        port: env_num("PORT", HTTP_PORT),
        https_port: env_num("HTTPS_PORT", HTTPS_PORT),
        lan_ip: lanip::detect(),
        start: Instant::now(),
    };

    let mut st = state::new(cfg.cam_w, cfg.cam_h).with_cfg(cfg.clone());

    // заглушка «камера не подключена»
    let (ph_rgb, ph_jpeg) = placeholder::make(cfg.cam_w, cfg.cam_h);
    state::set_placeholder(&st, ph_rgb, ph_jpeg);

    // виртуальная камера OBS
    let vcam: Arc<Mutex<Option<vcam::VCam>>> = Arc::new(Mutex::new(None));
    match vcam::VCam::new(cfg.cam_w, cfg.cam_h, cfg.cam_fps) {
        Ok(v) => {
            *vcam.lock().unwrap() = Some(v);
            state::set_cam_active(&st, true);
            log(&format!(
                "виртуальная камера «Phone Cam»: {}x{} @ {} fps (качество JPEG {:.2})",
                cfg.cam_w, cfg.cam_h, cfg.cam_fps, cfg.jpeg_q
            ));
            log("В Discord выбирай «Phone Cam» в настройках камеры.");
        }
        Err(e) => {
            state::set_cam_error(&st, &e);
            log(&format!("НЕ удалось запустить виртуальную камеру: {}", e));
            if e.contains("could not be started") {
                log("Похоже, канал занят: если OBS запущен, выключи в нём виртуальную камеру.");
            } else {
                log("Виртуальная камера не зарегистрирована — запусти Phone Cam.exe.");
            }
        }
    }

    // ссылка на камеру для корректного закрытия очереди при перезапуске
    st.vcam = vcam.clone();

    // цикл отправки кадров на виртуальную камеру
    {
        let st2 = st.clone();
        let vcam2 = vcam.clone();
        let cfg2 = cfg.clone();
        tokio::spawn(async move {
            cam_loop(st2, vcam2, cfg2).await;
        });
    }

    // HTTP
    let app = web::build_app(st.clone());
    let listener = match tokio::net::TcpListener::bind(("0.0.0.0", cfg.port)).await {
        Ok(l) => l,
        Err(e) => {
            log(&format!("HTTP-сервер не запущен: {}", e));
            return;
        }
    };
    log(&format!(
        "HTTP-сервер:  http://0.0.0.0:{}  (страница телефона: /)",
        cfg.port
    ));

    // HTTPS с самоподписанным сертификатом
    match cert::ensure_cert(&base, cfg.lan_ip.as_deref()) {
        Ok(pair) => match cert::server_config(&pair) {
            Ok(tls_cfg) => {
                let app2 = web::build_app(st.clone());
                tokio::spawn(async move {
                    let listener =
                        match tokio::net::TcpListener::bind(("0.0.0.0", cfg.https_port)).await {
                            Ok(l) => l,
                            Err(e) => {
                                log(&format!("HTTPS-порт не занят: {}", e));
                                return;
                            }
                        };
                    let acceptor = tokio_rustls::TlsAcceptor::from(tls_cfg);
                    loop {
                        let (stream, _) = match listener.accept().await {
                            Ok(x) => x,
                            Err(_) => return,
                        };
                        let acc = acceptor.clone();
                        let app3 = app2.clone();
                        tokio::spawn(async move {
                            if let Ok(tls) = acc.accept(stream).await {
                                // Router<()> после with_state — tower-сервис; мост в hyper
                                // и with_upgrades для WebSocket /stream — как внутри axum::serve
                                hyper::server::conn::http1::Builder::new()
                                    .serve_connection(
                                        hyper_util::rt::TokioIo::new(tls),
                                        hyper_util::service::TowerToHyperService::new(app3),
                                    )
                                    .with_upgrades()
                                    .await
                                    .ok();
                            }
                        });
                    }
                });
                log(&format!(
                    "HTTPS-сервер: https://0.0.0.0:{} (самоподписанный сертификат)",
                    cfg.https_port
                ));
            }
            Err(e) => log(&format!("HTTPS не запущен: {}", e)),
        },
        Err(e) => log(&format!("сертификат не сгенерирован: {}", e)),
    }

    if let Some(ip) = &cfg.lan_ip {
        log(&format!(
            "Открой на телефоне (в той же сети): http://{}:{}",
            ip, cfg.port
        ));
        log(&format!(
            "Или защищённая версия: https://{}:{}",
            ip, cfg.https_port
        ));
    }
    log(&format!(
        "Превью на ПК: http://127.0.0.1:{}/preview",
        cfg.port
    ));

    let _ = axum::serve(listener, app).await;
}

/// Отправка кадров на виртуальную камеру с заглушкой, когда телефон молчит.
async fn cam_loop(st: state::AppState, vcam: Arc<Mutex<Option<vcam::VCam>>>, cfg: Config) {
    let interval = Duration::from_secs_f64(1.0 / cfg.cam_fps.max(1.0));
    let mut last: Option<Arc<Vec<u8>>> = None;
    let mut was_stale = false;
    let mut failed = false;
    loop {
        let mut sleep_dur = interval;
        {
            // захват и работа под мьютексом — до любого await, чтобы future оставался Send
            let mut guard = vcam.lock().unwrap();
            if guard.is_none() {
                sleep_dur = Duration::from_millis(50);
            } else {
                let (rgb, last_ts) = {
                    let s = st.lock();
                    (s.latest_rgb.clone(), s.stats.last_ts)
                };
                let stale = last_ts == 0.0 || (now_f() - last_ts) > 4.0;
                if stale {
                    // телефон не передаёт кадры — показываем на камере надпись
                    if !was_stale {
                        let ph = st.lock().placeholder_jpeg.clone();
                        st.lock().latest_jpeg = Some(Arc::new(ph));
                        was_stale = true;
                    }
                    let ph = st.lock().placeholder_rgb.clone();
                    if let Err(e) = guard.as_mut().unwrap().send_rgb(&ph) {
                        state::set_cam_error(&st, &e);
                        log(&format!("ошибка отправки кадра в камеру: {}", e));
                        failed = true;
                    }
                } else {
                    was_stale = false;
                    if let Some(r) = rgb {
                        let same = last
                            .as_ref()
                            .map_or(false, |l| Arc::ptr_eq(l, &r));
                        if !same {
                            if let Err(e) = guard.as_mut().unwrap().send_rgb(&r) {
                                state::set_cam_error(&st, &e);
                                log(&format!("ошибка отправки кадра в камеру: {}", e));
                                failed = true;
                            } else {
                                st.lock().cam_frames_sent += 1;
                                last = Some(r);
                                // возраст кадра: от получения с телефона до отправки в камеру
                                state::note_cam_age(&st, (crate::now_f() - last_ts) * 1000.0);
                            }
                        }
                    }
                }
            }
        }
        if failed {
            return;
        }
        tokio::time::sleep(sleep_dur).await;
    }
}