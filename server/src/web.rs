// HTTP-обработчики: страницы, статус, QR, MJPEG, WebSocket-поток кадров.
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Map, Value};
use tokio_stream::StreamExt as _;

use common::{
    Settings, ASPECTS, FPS_OPTIONS, RESTART_CODE, TARGET_DIR_NAME, aspect_of, default_res,
    parse_res, res_ratio, local_appdata,
};

use crate::state::{handle_frame, AppState};

const PHONE_HTML: &[u8] = include_bytes!("../assets/phone.html");
const PREVIEW_HTML: &[u8] = include_bytes!("../assets/preview.html");

pub fn build_app(st: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/preview", get(preview_page))
        .route("/mjpeg", get(mjpeg))
        .route("/status", get(status))
        .route("/ca.pem", get(ca_cert))
        .route("/config", get(config))
        .route("/qr.png", get(qr_png))
        .route("/stream", get(ws_stream))
        .with_state(st)
}

async fn index() -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Body::from(Bytes::from_static(PHONE_HTML)),
    )
        .into_response()
}

async fn preview_page() -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Body::from(Bytes::from_static(PREVIEW_HTML)),
    )
        .into_response()
}

/// JSON-статус (те же поля, что и в python-версии — их читает лончер).
async fn status(State(st): State<AppState>) -> Response {
    let s = st.lock();
    let stale = s.stats.last_ts == 0.0 || (crate::now_f() - s.stats.last_ts) > 2.0;
    let recv_fps = if stale { 0.0 } else { (s.recv_fps * 10.0).round() / 10.0 };
    let src_resolution = if s.stats.src_w > 0 {
        format!("{}x{}", s.stats.src_w, s.stats.src_h)
    } else {
        String::new()
    };
    let uptime = st.cfg.start.elapsed().as_secs_f64();

    let mut m = Map::new();
    m.insert("frames".into(), json!(s.stats.frames));
    m.insert("bytes".into(), json!(s.stats.bytes));
    m.insert("last_ts".into(), json!(s.stats.last_ts));
    m.insert("cam_active".into(), json!(s.cam_active));
    m.insert("cam_error".into(), match &s.cam_error {
        Some(e) => json!(e),
        None => Value::Null,
    });
    m.insert("src_w".into(), json!(s.stats.src_w));
    m.insert("src_h".into(), json!(s.stats.src_h));
    m.insert(
        "resolution".into(),
        json!(format!("{}x{}", st.cfg.cam_w, st.cfg.cam_h)),
    );
    m.insert("fps_target".into(), json!(st.cfg.cam_fps));
    m.insert("uptime".into(), json!((uptime * 10.0).round() / 10.0));
    m.insert("cam_frames_sent".into(), json!(s.cam_frames_sent));
    m.insert("recv_fps".into(), json!(recv_fps));
    m.insert("src_resolution".into(), json!(src_resolution));
    // телеметрия задержек (EMA, мс; 0 — нет данных)
    let r1 = |x: f64| (x * 10.0).round() / 10.0;
    m.insert(
        "latency_ms".into(),
        json!({
            "decode": r1(s.stats.proc_decode_ms),
            "crop": r1(s.stats.proc_crop_ms),
            "encode": r1(s.stats.proc_encode_ms),
            "total": r1(s.stats.proc_total_ms),
            "e2e": r1(s.stats.e2e_ms),
            "cam_age": r1(s.stats.cam_age_ms),
        }),
    );
    if let Some(ip) = &st.cfg.lan_ip {
        m.insert("phone_url".into(), json!(format!("http://{}:{}", ip, st.cfg.port)));
        m.insert(
            "phone_url_https".into(),
            json!(format!("https://{}:{}", ip, st.cfg.https_port)),
        );
    }
    (
        [(header::CONTENT_TYPE, "application/json")],
        axum::body::Body::from(Value::Object(m).to_string()),
    )
        .into_response()
}

async fn config(State(st): State<AppState>) -> Response {
    let body = json!({
        "http_port": st.cfg.port,
        "https_port": st.cfg.https_port,
        "resolution": format!("{}x{}", st.cfg.cam_w, st.cfg.cam_h),
        "fps": st.cfg.cam_fps,
        "quality": st.cfg.jpeg_q,
        "aspect": aspect_of(st.cfg.cam_w, st.cfg.cam_h),
    });
    (
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(body.to_string()),
    )
        .into_response()
}

/// Сохранить одно поле settings.json (изменения с телефона должны пережить
/// перезапуск: лончер читает этот файл при старте сервера).
fn persist_settings(f: impl FnOnce(&mut Settings)) {
    let path = local_appdata().join(TARGET_DIR_NAME).join("settings.json");
    let mut s = Settings::load(&path);
    f(&mut s);
    let _ = s.save(&path);
}

/// QR-код с адресом страницы телефона (PNG в памяти), кэш по URL.
async fn qr_png(State(st): State<AppState>, query: RawQuery) -> Response {
    let q = query.0.unwrap_or_default();
    let url = match q.strip_prefix("url=") {
        Some(v) if !v.is_empty() => v.to_string(),
        _ => match &st.cfg.lan_ip {
            Some(ip) => format!("http://{}:{}", ip, st.cfg.port),
            None => String::new(),
        },
    };
    if url.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }

    let cached = st.lock().qr_cache.get(&url).cloned();
    let data = match cached {
        Some(d) => d,
        None => match make_qr_png(&url) {
            Some(d) => {
                st.lock().qr_cache.insert(url.clone(), d.clone());
                d
            }
            None => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from(data),
    )
        .into_response()
}

fn make_qr_png(url: &str) -> Option<Vec<u8>> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    let modules = code.width() as usize;
    let box_px = 6usize;
    let border = 2usize;
    let size = (modules + 2 * border) * box_px;

    // светлый фон #e8eaed
    let mut img = vec![0u8; size * size * 3];
    for px in img.chunks_exact_mut(3) {
        px.copy_from_slice(&[0xe8, 0xea, 0xed]);
    }
    // тёмные модули #0b0d10
    for my in 0..modules {
        for mx in 0..modules {
            if code[(mx, my)] == qrcode::types::Color::Dark {
                for by in 0..box_px {
                    for bx in 0..box_px {
                        // border — в модулях (quiet zone), как box_size/border у qrcode (Python)
                        let x = (border + mx) * box_px + bx;
                        let y = (border + my) * box_px + by;
                        let idx = (y * size + x) * 3;
                        img[idx] = 0x0b;
                        img[idx + 1] = 0x0d;
                        img[idx + 2] = 0x10;
                    }
                }
            }
        }
    }

    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, size as u32, size as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wtr = enc.write_header().ok()?;
        wtr.write_image_data(&img).ok()?;
    }
    Some(buf)
}

/// CA-сертификат для телефона (скачивание).
async fn ca_cert() -> Response {
    let path = common::exe_dir().join("cert.pem");
    match std::fs::read(&path) {
        Ok(data) => (
            [
                (header::CONTENT_TYPE, "application/x-pem-file"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"phonecam-ca.pem\"",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            Body::from(data),
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// MJPEG-поток для превью на ПК.
async fn mjpeg(State(st): State<AppState>) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(66));
        loop {
            ticker.tick().await;
            let jpeg = st.lock().latest_jpeg.clone();
            if let Some(j) = jpeg {
                let mut chunk = Vec::with_capacity(j.len() + 64);
                chunk.extend_from_slice(b"--frame\r\nContent-Type: image/jpeg\r\n\r\n");
                chunk.extend_from_slice(&j);
                chunk.extend_from_slice(b"\r\n");
                if tx.send(chunk).await.is_err() {
                    return;
                }
            }
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx)
        .map(|v| Ok::<_, std::convert::Infallible>(v));
    Response::builder()
        .header(
            header::CONTENT_TYPE,
            "multipart/x-mixed-replace; boundary=frame",
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .unwrap()
}

/// WebSocket: телефон шлёт JPEG-кадры бинарными сообщениями.
async fn ws_stream(
    ws: WebSocketUpgrade,
    State(st): State<AppState>,
) -> Response {
    ws.max_message_size(16 * 1024 * 1024)
        .on_upgrade(move |socket| socket_handler(socket, st))
}

async fn socket_handler(mut socket: WebSocket, st: AppState) {
    // Арбитраж единственного активного потока: первый подключённый клиент
    // активный, остальные — резерв (их кадры игнорируются). При отключении
    // активного резервный повышается и узнаёт об этом сообщением {role}.
    let (role_tx, mut role_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let id = {
        let mut clients = st.clients.lock().unwrap();
        clients.retain(|(_, tx)| !tx.is_closed());
        let id = st.next_client_id.fetch_add(1, Ordering::SeqCst) + 1;
        let first = clients.is_empty();
        clients.push((id, role_tx.clone()));
        let _ = role_tx.send(if first {
            "active".to_string()
        } else {
            "standby".to_string()
        });
        id
    };
    crate::log(&format!("телефон подключился (#{}{})", id, {
        let c = st.clients.lock().unwrap();
        if c.first().map(|(cid, _)| *cid == id).unwrap_or(false) { "" } else { ", резерв" }
    }));
    loop {
        tokio::select! {
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Binary(data))) => {
                        // обрабатываем кадры только активного клиента
                        let active = {
                            let c = st.clients.lock().unwrap();
                            c.first().map(|(cid, _)| *cid == id).unwrap_or(false)
                        };
                        if active {
                            let st2 = st.clone();
                            let _ = tokio::task::spawn_blocking(move || handle_frame(&data, &st2)).await;
                        }
                    }
                    Some(Ok(Message::Text(t))) => {
                        // текстовые команды с телефона: рукопожатие часов и настройки
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(t.as_str()) {
                            // рукопожатие синхронизации часов: {"sync": ts} ->
                            // {"sync_reply": ts, "server_ts": мс от эпохи}. Телефон по
                            // нему считает offset и проставляет метки захвата в часовом
                            // поясе сервера — иначе e2e-задержка искажается расхождением часов.
                            if let Some(sync) = v.get("sync") {
                                let reply = json!({
                                    "sync_reply": sync,
                                    "server_ts": (crate::now_f() * 1000.0) as i64,
                                });
                                let _ = socket.send(Message::Text(reply.to_string().into())).await;
                            }
                            // Настройки камеры с телефона: формат + разрешение + FPS.
                            // Они фиксируются на старте сервера, поэтому сохраняем в
                            // settings.json и просим лончер перезапуск (маркер + код
                            // выхода RESTART_CODE).
                            if let Some(s2) = v.get("set_settings").and_then(|x| x.as_object()) {
                                let cur_aspect = aspect_of(st.cfg.cam_w, st.cfg.cam_h);
                                let aspect = s2
                                    .get("aspect")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or(cur_aspect);
                                if ASPECTS.contains(&aspect) {
                                    let fps = s2
                                        .get("fps")
                                        .and_then(|x| x.as_u64())
                                        .unwrap_or(st.cfg.cam_fps as u64) as u32;
                                    if FPS_OPTIONS.contains(&fps) {
                                        let target = match aspect {
                                            "4:3" => 4.0 / 3.0,
                                            "1:1" => 1.0,
                                            "9:16" => 9.0 / 16.0,
                                            _ => 16.0 / 9.0,
                                        };
                                        let (mut rw, mut rh) = s2
                                            .get("res")
                                            .and_then(|x| x.as_str())
                                            .and_then(parse_res)
                                            .unwrap_or((st.cfg.cam_w, st.cfg.cam_h));
                                        // разрешение должно соответствовать формату — иначе дефолт
                                        if (res_ratio(rw, rh) - target).abs() >= 0.02 * target {
                                            if let Some((dw, dh)) = parse_res(default_res(aspect)) {
                                                rw = dw;
                                                rh = dh;
                                            }
                                        }
                                        let changed = aspect != cur_aspect
                                            || rw != st.cfg.cam_w
                                            || rh != st.cfg.cam_h
                                            || fps as f64 != st.cfg.cam_fps;
                                        if changed {
                                            let (aw, ah, af) = (
                                                aspect.to_string(),
                                                format!("{}x{}", rw, rh),
                                                fps,
                                            );
                                            persist_settings(|s| {
                                                s.cam_aspect = aw.clone();
                                                s.cam_res = ah.clone();
                                                s.cam_fps = af;
                                            });
                                            // маркер + код выхода: лончер перезапустит сервер
                                            let _ = std::fs::write(common::restart_marker_path(), aw.as_bytes());
                                            // закрыть очередь виртуальной камеры ЧИСТО (STOPPING):
                                            // фильтр OBS/Discord увидит это состояние, закроет
                                            // старое отображение и сам откроет очередь нового
                                            // сервера — картинка не пропадёт
                                            if let Some(mut cam) = st.vcam.lock().unwrap().take() {
                                                cam.close();
                                            }
                                            crate::log(&format!(
                                                "запрошены настройки камеры {} {} @ {} fps: перезапуск сервера",
                                                aw, ah, af
                                            ));
                                            std::process::exit(RESTART_CODE as i32);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => {}
                }
            }
            role = role_rx.recv() => {
                match role {
                    Some(r) => {
                        let _ = socket.send(Message::Text(r.into())).await;
                    }
                    // канал закрыт — клиент unregister-нут вне цикла; выходим
                    None => break,
                }
            }
        }
    }
    // unregister; при уходе активного клиента повышаем первого резервного
    let promoted = {
        let mut clients = st.clients.lock().unwrap();
        clients.retain(|(cid, _)| *cid != id);
        clients.first().map(|c| c.0)
    };
    if let Some(pid) = promoted {
        let reg = st.clients.lock().unwrap();
        if let Some((_, tx)) = reg.iter().find(|(cid, _)| *cid == pid) {
            let _ = tx.send("active".to_string());
        }
        crate::log(&format!("клиент #{} повышен до активного", pid));
    }
    crate::log("телефон отключился");
}