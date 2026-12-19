// PhoneCam — лончер: порт PhoneCamLauncher.cs (C# WinForms → eframe/egui + tray-icon).
//
// Возможности:
//   * окно с адресом для телефона и состоянием сервера/камеры/телефона;
//   * значок в трее: закрытие окна = сворачивание в трей (настраивается);
//   * автозапуск вместе с Windows (настраивается);
//   * запуск/остановка сервера кнопкой; журнал сервера — server.log.
//
// Режимы: Phone Cam.exe | /autostart | /uninstall | /demo-overlay
// Защита: один экземпляр за раз (mutex), сервер не остаётся сиротой (Job Object).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Read as _;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::loc;
use common::win;
use common::{
    local_appdata, exe_dir, Settings, cam_dims, cam_jpeg_q, ASPECTS, QUALITIES, CAM_NAME, CLSID,
    CATEGORY_VIDEO_IN, COFFEE_URL, HTTP_PORT, HTTPS_PORT, RESTART_CODE, RUN_VALUE_NAME,
    SERVER_EXE, TARGET_DIR_NAME,
};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, RichText, Stroke,
    StrokeKind, Vec2,
};

// ---------- цвета (те же, что в C#-версии) ----------

const BG: Color32 = Color32::from_rgb(24, 27, 32);
const FG: Color32 = Color32::from_rgb(232, 234, 237);
const FILL: Color32 = Color32::from_rgb(32, 37, 45);
const PANEL_BORDER: Color32 = Color32::from_rgb(44, 51, 61);
const GREEN: Color32 = Color32::from_rgb(61, 220, 132);
const YELLOW: Color32 = Color32::from_rgb(245, 185, 66);
#[allow(dead_code)]
const RED: Color32 = Color32::from_rgb(255, 92, 92);
const GRAY: Color32 = Color32::from_rgb(154, 161, 171);
const BTN_BORDER: Color32 = Color32::from_rgb(58, 66, 77);
const VEIL: Color32 = Color32::from_rgb(17, 19, 24);
const DARK_BOX: Color32 = Color32::from_rgb(29, 35, 43);

type RGB3 = [u8; 3];
const GREEN3: RGB3 = [61, 220, 132];
const YELLOW3: RGB3 = [245, 185, 66];
const RED3: RGB3 = [255, 92, 92];
const GRAY3: RGB3 = [154, 161, 171];

fn rgb3(c: RGB3) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

// Отладочный журнал лончера (launcher-debug.log рядом с settings.json):
// события жизненного цикла сервера — для диагностики перезапусков
fn dbg(msg: &str) {
    use std::io::Write;
    let path = local_appdata().join(TARGET_DIR_NAME).join("launcher-debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{}", msg);
    }
}

fn font(size: f32, bold: bool) -> FontId {
    FontId::new(
        size,
        if bold {
            FontFamily::Name("pcbold".into())
        } else {
            FontFamily::Proportional
        },
    )
}

// ---------- Job Object: сервер умирает вместе с лончером ----------

#[repr(C)]
#[allow(dead_code)]
struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[allow(dead_code)]
struct IO_COUNTERS {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[allow(dead_code)]
struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    io_info: IO_COUNTERS,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

type HWND_ = *mut std::os::raw::c_void;

#[link(name = "kernel32")]
extern "C" {
    fn CreateJobObjectW(attrs: HWND_, name: *const u16) -> HWND_;
    fn SetInformationJobObject(job: HWND_, class: i32, info: *mut std::os::raw::c_void, len: u32) -> i32;
    fn AssignProcessToJobObject(job: HWND_, process: HWND_) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> HWND_;
    fn CloseHandle(handle: HWND_) -> i32;
}

const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;

/// Назначает процесс Job-объекту с KILL_ON_JOB_CLOSE.
/// Ручка job намеренно не закрывается: она умрёт вместе с лончером и унесёт сервер.
fn assign_to_job(pid: u32) {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                ..std::mem::zeroed()
            },
            ..std::mem::zeroed()
        };
        let r = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &mut info as *mut _ as *mut std::os::raw::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if r == 0 {
            CloseHandle(job);
            return;
        }
        let h = OpenProcess(0x001F0FFF, 0, pid);
        if h.is_null() {
            CloseHandle(job);
            return;
        }
        AssignProcessToJobObject(job, h);
        CloseHandle(h);
    }
}

// ---------- скрытые процессы / порты / HTTP ----------

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn cmd_hidden(program: &str, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    c.args(args);
    c.creation_flags(CREATE_NO_WINDOW);
    c.stdout(std::process::Stdio::null());
    c.stderr(std::process::Stdio::null());
    c.stdin(std::process::Stdio::null());
    c
}

fn run_captured(program: &str, args: &[&str]) -> String {
    cmd_hidden(program, args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

fn port_in_use(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}

fn build_agent(timeout_ms: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(timeout_ms))
        .timeout_read(Duration::from_millis(timeout_ms))
        .timeout_write(Duration::from_millis(timeout_ms))
        .build()
}

fn http_get(agent: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    match agent.get(url).call() {
        Ok(resp) => {
            let mut buf = Vec::new();
            resp.into_reader().read_to_end(&mut buf).ok()?;
            Some(buf)
        }
        Err(_) => None,
    }
}

// ---------- состояние интерфейса ----------

#[derive(Clone, Copy, PartialEq)]
enum Pending {
    Show,
    ToggleServer,
    OpenSettings,
    Exit,
}

#[derive(Clone)]
struct Draft {
    auto_start: bool,
    start_minimized: bool,
    minimize_to_tray: bool,
    auto_start_server: bool,
    language: String,
    cam_aspect: String,
    cam_quality: String,
}

impl Draft {
    fn from_settings(s: &Settings) -> Draft {
        Draft {
            auto_start: s.auto_start,
            start_minimized: s.start_minimized,
            minimize_to_tray: s.minimize_to_tray,
            auto_start_server: s.auto_start_server,
            language: s.language.clone(),
            cam_aspect: s.cam_aspect.clone(),
            cam_quality: s.cam_quality.clone(),
        }
    }
}

struct UiState {
    settings: Settings,
    // состояние сервера — ключ перевода + аргументы (язык переключается на лету)
    state_key: String,
    state_args: Vec<String>,
    state_color: RGB3,
    server_pid: Option<u32>,
    // дескриптор процесса сервера: держим до чтения кода выхода (после
    // выхода процесса объект жив, пока открыт хоть один хендл)
    server_child: Option<std::process::Child>,
    phone_key: String,
    phone_args: Vec<String>,
    phone_color: RGB3,
    cam_key: String,
    cam_args: Vec<String>,
    cam_color: RGB3,
    stats_key: String,
    stats_args: Vec<String>,
    log_entries: Vec<(String, Vec<String>)>,
    log_color: RGB3,
    qr: Option<egui::ColorImage>,
    qr_url: Option<String>,
    qr_busy: bool,
    busy: Option<String>,
    busy_await_status: bool,
    busy_start: Option<Instant>,
    settings_open: bool,
    draft: Draft,
    pending: Option<Pending>,
    exiting: bool,
    tray_hint_shown: bool,
    last_frames: i64,
}

impl UiState {
    fn new(settings: Settings) -> UiState {
        let draft = Draft::from_settings(&settings);
        UiState {
            settings,
            state_key: String::new(),
            state_args: vec![],
            state_color: GRAY3,
            server_pid: None,
            server_child: None,
            phone_key: "bc_waiting".into(),
            phone_args: vec![],
            phone_color: GRAY3,
            cam_key: String::new(),
            cam_args: vec![],
            cam_color: GRAY3,
            stats_key: "stats_dash".into(),
            stats_args: vec![],
            log_entries: vec![],
            log_color: YELLOW3,
            qr: None,
            qr_url: None,
            qr_busy: false,
            busy: None,
            busy_await_status: false,
            busy_start: None,
            settings_open: false,
            draft,
            pending: None,
            exiting: false,
            tray_hint_shown: false,
            last_frames: -1,
        }
    }
}

fn set_state(st: &mut UiState, key: &str, args: &[&str], color: RGB3) {
    st.state_key = key.to_string();
    st.state_args = args.iter().map(|s| s.to_string()).collect();
    st.state_color = color;
}

fn append_log(st: &mut UiState, key: &str, args: &[&str], color: RGB3) {
    st.log_entries.push((key.to_string(), args.iter().map(|s| s.to_string()).collect()));
    if st.log_entries.len() > 4 {
        st.log_entries.remove(0);
    }
    st.log_color = color;
}

// журнал показывает текущее состояние: строка заменяется, а не дополняется
fn set_log(st: &mut UiState, key: &str, args: &[&str], color: RGB3) {
    st.log_entries.clear();
    st.log_entries.push((key.to_string(), args.iter().map(|s| s.to_string()).collect()));
    st.log_color = color;
}

// сервер остановлен: код для телефона больше не актуален — убираем с экрана
fn clear_connection_info(st: &mut UiState) {
    st.qr = None;
    st.qr_url = None;
}

// ---------- управление сервером ----------

// разрешение и JPEG-качество виртуальной камеры из текущих настроек
fn cam_dims_snapshot(state: &Arc<Mutex<UiState>>) -> (u32, u32) {
    let st = state.lock().unwrap();
    cam_dims(&st.settings.cam_aspect, &st.settings.cam_quality)
}

fn cam_jpeg_q_snapshot(state: &Arc<Mutex<UiState>>) -> f64 {
    let st = state.lock().unwrap();
    cam_jpeg_q(&st.settings.cam_quality)
}

fn start_server(state: &Arc<Mutex<UiState>>, ctx: &egui::Context, base_dir: &Path, target: &Path) {
    {
        let mut st = state.lock().unwrap();
        // settings.json на диске — источник истины: телефон мог изменить
        // формат/качество с момента запуска лончера
        st.settings = Settings::load(&target.join("settings.json"));
        if st.server_pid.map(win::pid_alive).unwrap_or(false) {
            dbg("start_server: already running");
            return;
        }
    }
    let server_exe = base_dir.join(SERVER_EXE);
    if !server_exe.exists() {
        dbg("start_server: server exe missing");
        let mut st = state.lock().unwrap();
        append_log(&mut st, "log_server_missing", &[], RED3);
        set_state(&mut st, "log_server_missing2", &[], GRAY3);
        return;
    }
    {
        let mut st = state.lock().unwrap();
        st.server_pid = None;
        st.busy = Some(loc::t(&st.settings.language, "busy_start"));
        st.busy_await_status = false;
        st.busy_start = Some(Instant::now());
    }
    // все долгие шаги (проверка портов, прибитие сирот, старт процесса) — в фоне,
    // UI-поток свободен, а пользователь видит индикатор
    let state2 = state.clone();
    let ctx2 = ctx.clone();
    let server_exe2 = server_exe.clone();
    let base2 = base_dir.to_path_buf();
    let target2 = target.to_path_buf();
    let mut saved_child: Option<std::process::Child> = None;
    std::thread::spawn(move || {
        let mut err: Option<String> = None;
        let mut pid: Option<u32> = None;
        if port_in_use(HTTP_PORT) || port_in_use(HTTPS_PORT) {
            // если лончер когда-то закрыли жёстко, server.exe мог остаться сиротой
            // и держать порты — убираем его
            let dir = base2.to_string_lossy().to_string();
            win::kill_processes_under(&[SERVER_EXE], &dir);
            std::thread::sleep(Duration::from_millis(700));
        }
        let port_busy = port_in_use(HTTP_PORT) || port_in_use(HTTPS_PORT);
        if !port_busy {
            let _ = std::fs::create_dir_all(&target2);
            // параметры виртуальной камеры — из settings.json (Resolution/качество)
            let (cw, ch) = cam_dims_snapshot(&state2);
            let jq = cam_jpeg_q_snapshot(&state2);
            let child = std::process::Command::new(&server_exe2)
                .current_dir(&base2)
                .env("CAM_W", cw.to_string())
                .env("CAM_H", ch.to_string())
                .env("CAM_JPEG_Q", jq.to_string())
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .stdin(std::process::Stdio::null())
                .spawn();
            match child {
                Ok(c) => {
                    let pid0 = c.id();
                    assign_to_job(pid0);
                    // Child сохраняем: его хендл держит объект процесса живым,
                    // чтобы позже прочитать код выхода (например, запрос перезапуска)
                    saved_child = Some(c);
                    pid = Some(pid0);
                }
                Err(e) => err = Some(e.to_string()),
            }
        }
        let mut st = state2.lock().unwrap();
        st.server_child = saved_child.take();
        if let Some(e) = err {
            dbg(&format!("start_server: failed {}", e));
            st.busy = None;
            append_log(&mut st, "log_start_failed", &[e.as_str()], RED3);
            set_state(&mut st, "status_off", &[], GRAY3);
        } else if port_busy {
            dbg("start_server: port busy");
            st.busy = None;
            append_log(&mut st, "log_port_busy", &[], RED3);
            set_state(&mut st, "status_port_busy", &[], YELLOW3);
        } else if let Some(p) = pid {
            dbg(&format!("start_server: spawned {}", p));
            st.server_pid = Some(p);
            set_state(&mut st, "status_starting", &[], YELLOW3);
            set_log(&mut st, "log_enabled", &[], GREEN3);
            // индикатор снимется, когда сервер ответит на /status (см. poll_loop)
            st.busy_await_status = true;
        }
        drop(st);
        ctx2.request_repaint();
    });
}

fn stop_server(state: &Arc<Mutex<UiState>>, ctx: &egui::Context, interactive: bool) {
    let pid = {
        let mut st = state.lock().unwrap();
        st.server_pid.take()
    };
    let pid = match pid {
        Some(p) if win::pid_alive(p) => p,
        _ => {
            let mut st = state.lock().unwrap();
            set_state(&mut st, "status_off", &[], GRAY3);
            return;
        }
    };
    if !interactive {
        // при выходе приложения убиваем дерево синхронно, чтобы процесс не убежал
        let pid_s = pid.to_string();
        let _ = cmd_hidden("taskkill", &["/PID", pid_s.as_str(), "/T", "/F"]).status();
        win::wait_pid_exit(pid, 3000);
        let mut st = state.lock().unwrap();
        st.server_child = None;
        set_state(&mut st, "status_off", &[], GRAY3);
        return;
    }
    {
        let mut st = state.lock().unwrap();
        st.busy = Some(loc::t(&st.settings.language, "busy_stop"));
        st.busy_await_status = false;
        st.busy_start = Some(Instant::now());
    }
    // server.exe может иметь дочерние процессы — убиваем всё дерево,
    // иначе потомки продолжат держать порты и виртуальную камеру
    let state2 = state.clone();
    let ctx2 = ctx.clone();
    std::thread::spawn(move || {
        let pid_s = pid.to_string();
        let _ = cmd_hidden("taskkill", &["/PID", pid_s.as_str(), "/T", "/F"]).status();
        win::wait_pid_exit(pid, 3000);
        // пока идёт остановка, проверяем что всё действительно остановлено:
        // процесс мёртв и оба порта свободны
        let mut guard = 0;
        while guard < 15 {
            let dead = !win::pid_alive(pid);
            let ports_free = !port_in_use(HTTP_PORT) && !port_in_use(HTTPS_PORT);
            if dead && ports_free {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
            guard += 1;
        }
        let mut st = state2.lock().unwrap();
        st.server_child = None;
        st.busy = None;
        set_state(&mut st, "status_off", &[], GRAY3);
        set_log(&mut st, "log_disabled", &[], GRAY3);
        clear_connection_info(&mut st);
        drop(st);
        ctx2.request_repaint();
    });
}

// ---------- опрос сервера ----------

// ключ перевода для уровня качества
fn quality_key(q: &str) -> &'static str {
    match q {
        "low" => "q_low",
        "high" => "q_high",
        _ => "q_medium",
    }
}

fn format_fps(v: f64) -> String {
    if v >= 10.0 {
        return format!("{}", v.round() as i64);
    }
    // как .NET "0.#": не более одного знака после запятой, без хвостового нуля
    let r = (v * 10.0).round() / 10.0;
    if (r * 10.0).round() as i64 % 10 == 0 {
        format!("{}", r as i64)
    } else {
        format!("{:.1}", r)
    }
}

fn poll_loop(state: Arc<Mutex<UiState>>, ctx: egui::Context, stop: Arc<AtomicBool>) {
    let agent = build_agent(600);
    let qr_agent = build_agent(1500);
    let mut interval_ms = 1500u64;
    let status_url = format!("http://127.0.0.1:{}/status", HTTP_PORT);
    let qr_url = format!("http://127.0.0.1:{}/qr.png", HTTP_PORT);
    while !stop.load(Ordering::Relaxed) {
        let pid = state.lock().unwrap().server_pid;
        let json_bytes = http_get(&agent, &status_url);
        let port_free = !port_in_use(HTTP_PORT);

        // сервер упал?
        {
            let mut st = state.lock().unwrap();
            if let Some(p) = pid {
                if !win::pid_alive(p) {
                    st.server_pid = None;
                    let marker = common::restart_marker_path();
                    let code = win::exit_code(p);
                    dbg(&format!("poll: server {} died, exit={:?}, marker={}", p, code, marker.exists()));
                    if code == Some(RESTART_CODE) || marker.exists() {
                        // телефон запросил новый формат камеры: настройки уже на
                        // диске — тихо перезапускаем сервер с новыми параметрами
                        let _ = std::fs::remove_file(&marker);
                        st.settings = Settings::load(
                            &local_appdata().join(TARGET_DIR_NAME).join("settings.json"),
                        );
                        drop(st);
                        let base = exe_dir();
                        let target = local_appdata().join(TARGET_DIR_NAME);
                        dbg("poll: restarting server");
                        start_server(&state, &ctx, &base, &target);
                        continue;
                    }
                    append_log(&mut st, "log_crash", &[], RED3);
                    st.server_child = None;
                    set_state(&mut st, "status_off", &[], GRAY3);
                    clear_connection_info(&mut st);
                }
            }
        }
        let srv_alive = state
            .lock()
            .unwrap()
            .server_pid
            .map(win::pid_alive)
            .unwrap_or(false);

        match json_bytes {
            None => {
                let mut st = state.lock().unwrap();
                st.last_frames = -1;
                if st.server_pid.is_none() && port_free {
                    set_state(&mut st, "status_off", &[], GRAY3);
                }
                st.phone_key = "bc_no_answer".into();
                st.phone_args.clear();
                st.phone_color = GRAY3;
                st.cam_key = "cam_pending".into();
                st.cam_args.clear();
                st.cam_color = GRAY3;
                st.stats_key = "stats_dash".into();
                st.stats_args.clear();
                clear_connection_info(&mut st);
                // сервер так и не поднялся — снимаем индикатор, чтобы окно не блокировало навсегда
                if st.busy_await_status {
                    if let Some(bs) = st.busy_start {
                        if bs.elapsed().as_secs() > 20 {
                            st.busy = None;
                            st.busy_await_status = false;
                            append_log(&mut st, "log_timeout20", &[], RED3);
                            set_state(&mut st, "status_no_answer", &[], YELLOW3);
                        }
                    }
                }
                drop(st);
                // сервера нет — опрашиваем реже, интерфейс остаётся свободным
                interval_ms = (interval_ms + 1000).min(5000);
            }
            Some(bytes) => {
                interval_ms = 1500;
                let json = String::from_utf8_lossy(&bytes).to_string();
                let v: serde_json::Value =
                    serde_json::from_str(&json).unwrap_or(serde_json::Value::Null);
                let phone_url = v
                    .get("phone_url")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();

                let mut spawn_qr = false;
                {
                    let mut st = state.lock().unwrap();
                    if st.busy_await_status {
                        // сервер отвечает — индикатор больше не нужен
                        st.busy = None;
                        st.busy_await_status = false;
                    }
                    // QR-код для телефона: грузим один раз на адрес, в фоне
                    if !phone_url.is_empty()
                        && st.qr_url.as_deref() != Some(phone_url.as_str())
                        && !st.qr_busy
                    {
                        st.qr_busy = true;
                        spawn_qr = true;
                    }

                    let frames = v.get("frames").and_then(|x| x.as_i64()).unwrap_or(0);
                    let cam_active = v.get("cam_active").and_then(|x| x.as_bool()).unwrap_or(false);
                    let cam_error = v.get("cam_error").and_then(|x| x.as_str()).unwrap_or("");
                    let cam_frames = v.get("cam_frames_sent").and_then(|x| x.as_i64());
                    let src_resolution = v
                        .get("src_resolution")
                        .and_then(|x| x.as_str())
                        .unwrap_or("");
                    let recv_fps = v.get("recv_fps").and_then(|x| x.as_f64()).unwrap_or(0.0);

                    let fresh = if st.last_frames < 0 {
                        frames > 0
                    } else {
                        frames > st.last_frames
                    };
                    st.last_frames = frames;

                    if srv_alive {
                        set_state(&mut st, "status_on", &[], GREEN3);
                    } else if st.server_pid.is_none() {
                        set_state(&mut st, "status_running", &[], YELLOW3);
                    }

                    if cam_active {
                        st.cam_key = "cam_working".into();
                        st.cam_args.clear();
                        st.cam_color = GREEN3;
                    } else if !cam_error.is_empty() {
                        st.cam_key = "cam_error".into();
                        st.cam_args = vec![cam_error.to_string()];
                        st.cam_color = RED3;
                    } else {
                        st.cam_key = "cam_pending".into();
                        st.cam_args.clear();
                        st.cam_color = GRAY3;
                    }

                    if fresh {
                        // фактический режим передачи с телефона: разрешение + fps
                        let mut mode = String::new();
                        if !src_resolution.is_empty() && src_resolution != "0x0" {
                            mode = format!(" — {}", src_resolution);
                            if recv_fps > 0.0 {
                                mode += &format!(" @ {} к/с", format_fps(recv_fps));
                            }
                        } else if recv_fps > 0.0 {
                            mode = format!(" — {} к/с", format_fps(recv_fps));
                        }
                        st.phone_key = "bc_live".into();
                        st.phone_args = vec![mode];
                        st.phone_color = GREEN3;
                    } else if frames > 0 {
                        st.phone_key = "bc_lost".into();
                        st.phone_args.clear();
                        st.phone_color = YELLOW3;
                    } else {
                        st.phone_key = "bc_waiting".into();
                        st.phone_args.clear();
                        st.phone_color = GRAY3;
                    }

                    let cam_part = match cam_frames {
                        Some(n) => n.to_string(),
                        None => "—".to_string(),
                    };
                    st.stats_key = "stats_line".into();
                    st.stats_args = vec![frames.to_string(), cam_part];
                }
                if spawn_qr {
                    let st2 = state.clone();
                    let ctx2 = ctx.clone();
                    let qa = qr_agent.clone();
                    let url = qr_url.clone();
                    std::thread::spawn(move || {
                        let bytes = http_get(&qa, &url);
                        let mut img = None;
                        if let Some(b) = bytes {
                            if b.len() >= 64 {
                                if let Ok(decoded) = image::load_from_memory(&b) {
                                    let rgba = decoded.to_rgba8();
                                    let (w, h) = rgba.dimensions();
                                    let pixels: Vec<Color32> = rgba
                                        .into_raw()
                                        .chunks_exact(4)
                                        .map(|c| {
                                            Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
                                        })
                                        .collect();
                                    img = Some(egui::ColorImage::new([w as usize, h as usize], pixels));
                                }
                            }
                        }
                        let mut st = st2.lock().unwrap();
                        if let Some(im) = img {
                            st.qr = Some(im);
                            st.qr_url = Some(url);
                        }
                        st.qr_busy = false;
                        drop(st);
                        ctx2.request_repaint();
                    });
                }
            }
        }
        ctx.request_repaint();
        std::thread::sleep(Duration::from_millis(interval_ms));
    }
}

// ---------- регистрация камеры / брандмауэр / автозапуск ----------

fn register_camera(base_dir: &Path, target: &Path, state: &Arc<Mutex<UiState>>) {
    let src64 = base_dir.join("dll").join("obs-virtualcam-module64.dll");
    let src32 = base_dir.join("dll").join("obs-virtualcam-module32.dll");
    if !src64.exists() || !src32.exists() {
        let mut st = state.lock().unwrap();
        append_log(&mut st, "log_no_dlls", &[], RED3);
        return;
    }
    let _ = std::fs::create_dir_all(target);
    let dst64 = target.join("obs-virtualcam-module64.dll");
    let dst32 = target.join("obs-virtualcam-module32.dll");
    // DLL может быть занята другим процессом (например Discord, если в нём
    // выбрана камера Phone Cam) — тогда копируем только если файла ещё нет
    let copied64 = std::fs::copy(&src64, &dst64).is_ok();
    if !copied64 && !dst64.exists() {
        let mut st = state.lock().unwrap();
        let t = target.to_string_lossy().to_string();
        append_log(&mut st, "log_dll_failed", &[t.as_str()], RED3);
        return;
    }
    let copied32 = std::fs::copy(&src32, &dst32).is_ok();
    if !copied32 && !dst32.exists() {
        let mut st = state.lock().unwrap();
        let t = target.to_string_lossy().to_string();
        append_log(&mut st, "log_dll_failed", &[t.as_str()], RED3);
        return;
    }

    let clsid = format!("Software\\Classes\\CLSID\\{}", CLSID);
    let clsid32 = format!("Software\\Classes\\WOW6432Node\\CLSID\\{}", CLSID);
    let cat = format!("Software\\Classes\\CLSID\\{}\\Instance\\{}", CATEGORY_VIDEO_IN, CLSID);
    let cat32 = format!(
        "Software\\Classes\\WOW6432Node\\CLSID\\{}\\Instance\\{}",
        CATEGORY_VIDEO_IN, CLSID
    );
    let dst64s = dst64.to_string_lossy().to_string();
    let dst32s = dst32.to_string_lossy().to_string();
    let mut ok = true;
    ok &= win::reg_set(win::HKCU, &clsid, None, CAM_NAME);
    ok &= win::reg_set(win::HKCU, &format!("{}\\InprocServer32", clsid), None, &dst64s);
    ok &= win::reg_set(win::HKCU, &format!("{}\\InprocServer32", clsid), Some("ThreadingModel"), "Both");
    ok &= win::reg_set(win::HKCU, &clsid32, None, CAM_NAME);
    ok &= win::reg_set(win::HKCU, &format!("{}\\InprocServer32", clsid32), None, &dst32s);
    ok &= win::reg_set(win::HKCU, &format!("{}\\InprocServer32", clsid32), Some("ThreadingModel"), "Both");
    ok &= win::reg_set(win::HKCU, &cat, Some("FriendlyName"), CAM_NAME);
    ok &= win::reg_set(win::HKCU, &cat32, Some("FriendlyName"), CAM_NAME);
    if !ok {
        let mut st = state.lock().unwrap();
        append_log(&mut st, "log_register_failed", &["registry write failed"], RED3);
    }
}

fn ensure_firewall(state: &Arc<Mutex<UiState>>) {
    let out = run_captured("netsh", &["advfirewall", "firewall", "show", "rule", "name=PhoneCam"]);
    if out.to_lowercase().contains("phonecam") {
        return;
    }
    let code = cmd_hidden(
        "netsh",
        &[
            "advfirewall",
            "firewall",
            "add",
            "rule",
            "name=PhoneCam",
            "dir=in",
            "action=allow",
            "protocol=TCP",
            "localport=8443,8444",
        ],
    )
    .status()
    .map(|s| s.code().unwrap_or(-1))
    .unwrap_or(-1);
    if code != 0 {
        let mut st = state.lock().unwrap();
        append_log(&mut st, "log_firewall", &[], YELLOW3);
    }
}

fn set_autostart(on: bool) {
    let path = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    if on {
        if let Ok(exe) = std::env::current_exe() {
            let value = format!("\"{}\" /autostart", exe.to_string_lossy());
            let _ = win::reg_set(win::HKCU, path, Some(RUN_VALUE_NAME), &value);
        }
    } else {
        win::reg_delete_value(win::HKCU, path, RUN_VALUE_NAME);
    }
}

fn uninstall(target: &Path, lang: &str) {
    win::reg_delete_tree(win::HKCU, &format!("Software\\Classes\\CLSID\\{}", CLSID));
    win::reg_delete_tree(win::HKCU, &format!("Software\\Classes\\WOW6432Node\\CLSID\\{}", CLSID));
    win::reg_delete_tree(
        win::HKCU,
        &format!("Software\\Classes\\CLSID\\{}\\Instance\\{}", CATEGORY_VIDEO_IN, CLSID),
    );
    win::reg_delete_tree(
        win::HKCU,
        &format!(
            "Software\\Classes\\WOW6432Node\\CLSID\\{}\\Instance\\{}",
            CATEGORY_VIDEO_IN, CLSID
        ),
    );
    set_autostart(false);
    let _ = std::fs::remove_dir_all(target);
    win::msg_box(
        &loc::t(lang, "msg_uninstall_done"),
        "Phone Cam",
        win::MB_OK | win::MB_ICONINFORMATION,
    );
}

// ---------- иконка ----------

fn load_icon_data(base_dir: &Path) -> egui::IconData {
    let p = base_dir.join("phonecam.ico");
    if let Ok(bytes) = std::fs::read(&p) {
        if let Ok(img) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Ico) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            return egui::IconData {
                rgba: rgba.into_raw(),
                width: w,
                height: h,
            };
        }
    }
    make_fallback_icon()
}

fn fill_rect(px: &mut [Color32], w: usize, x0: i32, y0: i32, x1: i32, y1: i32, c: Color32) {
    for y in y0..y1 {
        for x in x0..x1 {
            if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < px.len() / w {
                px[(y as usize) * w + x as usize] = c;
            }
        }
    }
}

fn fill_ellipse(px: &mut [Color32], w: usize, h: usize, cx: f32, cy: f32, rx: f32, ry: f32, c: Color32) {
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f32 - cx) / rx;
            let dy = (y as f32 - cy) / ry;
            if dx * dx + dy * dy <= 1.0 {
                px[y * w + x] = c;
            }
        }
    }
}

// значок рисуется на ходу: тёмный корпус камеры с зелёным объективом
fn make_fallback_icon() -> egui::IconData {
    let w = 32usize;
    let h = 32usize;
    let mut px = vec![Color32::TRANSPARENT; w * h];
    let body = Color32::from_rgb(52, 60, 74);
    let ring = Color32::from_rgb(18, 22, 28);
    let lens = Color32::from_rgb(61, 220, 132);
    fill_rect(&mut px, w, 2, 9, 30, 26, body); // корпус
    fill_rect(&mut px, w, 10, 4, 20, 10, body); // «горб» видоискателя
    fill_ellipse(&mut px, w, h, 16.0, 18.0, 7.0, 7.0, ring); // объектив
    fill_ellipse(&mut px, w, h, 16.0, 18.0, 3.0, 3.0, lens); // зелёная линза
    egui::IconData {
        rgba: px.into_iter().flat_map(|c| [c.r(), c.g(), c.b(), c.a()]).collect(),
        width: w as u32,
        height: h as u32,
    }
}

// ---------- шрифты ----------

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = format!(
        "{}\\Fonts",
        std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())
    );
    let mut have_reg = false;
    let mut have_bold = false;
    if let Ok(data) = std::fs::read(format!("{}\\segoeui.ttf", dir)) {
        fonts
            .font_data
            .insert("pcui".into(), Arc::new(egui::FontData::from_owned(data)));
        have_reg = true;
    }
    if let Ok(data) = std::fs::read(format!("{}\\segoeuib.ttf", dir)) {
        fonts
            .font_data
            .insert("pcui_bold".into(), Arc::new(egui::FontData::from_owned(data)));
        have_bold = true;
    }
    if have_reg {
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "pcui".into());
    }
    if have_bold {
        fonts
            .families
            .insert(egui::FontFamily::Name("pcbold".into()), vec!["pcui_bold".into()]);
    }
    ctx.set_fonts(fonts);
}

// ---------- виджеты ----------

// тёмная кнопка с подсветкой при наведении/нажатии
fn dark_button(ui: &mut egui::Ui, text: &str, accent: Option<Color32>) -> egui::Response {
    let size = ui.max_rect().size();
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let c = if response.is_pointer_button_down_on() {
        33
    } else if response.hovered() {
        51
    } else {
        42
    };
    ui.painter().rect(
        rect.shrink(0.5),
        CornerRadius::same(8),
        Color32::from_rgb(c, c + 7, c + 14),
        Stroke::new(1.0, accent.unwrap_or(BTN_BORDER)),
        StrokeKind::Outside,
    );
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, font(13.0, false), FG);
    response
}

// тёмный флажок: квадрат со скруглением и галочкой; клик по всей строке
fn dark_checkbox(ui: &mut egui::Ui, text: &str, checked: &mut bool) -> egui::Response {
    let size = ui.max_rect().size();
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *checked = !*checked;
    }
    let box_size = 18.0f32;
    let y = rect.min.y + (rect.height() - box_size) / 2.0;
    let box_rect = Rect::from_min_size(Pos2::new(rect.min.x, y), Vec2::splat(box_size));
    let fill = if *checked { GREEN } else { DARK_BOX };
    let border = if *checked { GREEN } else { BTN_BORDER };
    ui.painter().rect(
        box_rect,
        CornerRadius::same(4),
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Outside,
    );
    if *checked {
        let pen = Stroke::new(2.0, Color32::from_rgb(11, 31, 20));
        ui.painter().line_segment(
            [
                Pos2::new(box_rect.min.x + 4.0, y + 9.0),
                Pos2::new(box_rect.min.x + 7.0, y + 13.0),
            ],
            pen,
        );
        ui.painter().line_segment(
            [
                Pos2::new(box_rect.min.x + 7.0, y + 13.0),
                Pos2::new(box_rect.min.x + 13.0, y + 5.0),
            ],
            pen,
        );
    }
    ui.painter().text(
        Pos2::new(box_rect.max.x + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font(13.0, false),
        FG,
    );
    response
}

fn panel_rect(ui: &egui::Ui, rect: Rect) {
    ui.painter().rect(
        rect.shrink(0.5),
        CornerRadius::same(10),
        FILL,
        Stroke::new(1.0, PANEL_BORDER),
        StrokeKind::Outside,
    );
}

fn label_at(ui: &egui::Ui, pos: Pos2, text: &str, size: f32, color: Color32, bold: bool) {
    ui.painter().text(pos, Align2::LEFT_TOP, text, font(size, bold), color);
}

// ---------- приложение ----------

struct App {
    state: Arc<Mutex<UiState>>,
    base_dir: PathBuf,
    target: PathBuf,
    stop: Arc<AtomicBool>,
    // трей-хендлы (живут на главном потоке до выхода)
    _tray: tray_icon::TrayIcon,
    _menu: muda::Menu,
    mi_show: muda::MenuItem,
    mi_toggle: muda::MenuItem,
    mi_settings: muda::MenuItem,
    mi_exit: muda::MenuItem,
    last_menu_running: Option<bool>,
    last_menu_lang: String,
    demo_overlay: bool,
    demo_settings: bool,
    start_hidden: bool,
    first_frame: bool,
}

impl App {
    fn show_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn show_tray_hint(&self) {
        let (title, body) = {
            let mut st = self.state.lock().unwrap();
            if st.tray_hint_shown {
                return;
            }
            st.tray_hint_shown = true;
            (
                loc::t(&st.settings.language, "balloon_title"),
                loc::t(&st.settings.language, "balloon_body"),
            )
        };
        std::thread::spawn(move || win::balloon_hint(&title, &body, 4000));
    }

    fn exit_app(&mut self, ctx: &egui::Context) {
        {
            let mut st = self.state.lock().unwrap();
            st.exiting = true;
        }
        self.stop.store(true, Ordering::Relaxed);
        stop_server(&self.state, ctx, false);
        // трей-иконка удаляется автоматически при выходе процесса
        std::process::exit(0);
    }

    fn toggle_server(&mut self, ctx: &egui::Context) {
        let running = {
            let st = self.state.lock().unwrap();
            st.server_pid.map(win::pid_alive).unwrap_or(false)
        };
        if running {
            stop_server(&self.state, ctx, true);
        } else {
            start_server(&self.state, ctx, &self.base_dir, &self.target);
        }
    }

    fn open_settings(&mut self, ctx: &egui::Context) {
        self.show_window(ctx);
        let mut st = self.state.lock().unwrap();
        // актуальные значения с диска — их мог изменить телефон
        st.settings = Settings::load(&self.target.join("settings.json"));
        st.draft = Draft::from_settings(&st.settings);
        st.settings_open = true;
    }

    fn handle_pending(&mut self, ctx: &egui::Context) {
        let cmd = { self.state.lock().unwrap().pending.take() };
        let cmd = match cmd {
            Some(c) => c,
            None => return,
        };
        match cmd {
            Pending::Show => self.show_window(ctx),
            Pending::ToggleServer => self.toggle_server(ctx),
            Pending::OpenSettings => self.open_settings(ctx),
            Pending::Exit => self.exit_app(ctx),
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let minimize = {
            let st = self.state.lock().unwrap();
            if st.exiting {
                return;
            }
            st.settings.minimize_to_tray
        };
        if minimize {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.show_tray_hint();
        } else {
            self.exit_app(ctx);
        }
    }

    fn on_first_frame(&mut self, ctx: &egui::Context) {
        self.first_frame = false;
        // автозапуск должен соответствовать сохранённой настройке
        let auto_start = { self.state.lock().unwrap().settings.auto_start };
        set_autostart(auto_start);

        register_camera(&self.base_dir, &self.target, &self.state);
        ensure_firewall(&self.state);

        // UI продолжает работать, когда окно скрыто (команды трея, индикатор)
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);

        let (start_hidden, demo, auto_server) = {
            let st = self.state.lock().unwrap();
            (self.start_hidden, self.demo_overlay, st.settings.auto_start_server)
        };

        if demo {
            // служебный режим проверки индикатора: вуаль на 4 секунды
            let mut st = self.state.lock().unwrap();
            st.busy = Some(loc::t(&st.settings.language, "busy_start"));
            st.busy_start = Some(Instant::now());
            drop(st);
            let st2 = self.state.clone();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(4));
                st2.lock().unwrap().busy = None;
                ctx2.request_repaint();
            });
        }

        if self.demo_settings {
            // служебный режим /demo-settings: сразу открыть диалог настроек
            let mut st = self.state.lock().unwrap();
            st.draft = Draft::from_settings(&st.settings);
            st.settings_open = true;
        }

        if start_hidden {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.show_tray_hint();
        }

        if auto_server {
            start_server(&self.state, ctx, &self.base_dir, &self.target);
        } else {
            let mut st = self.state.lock().unwrap();
            set_state(&mut st, "status_off_hint", &[], GRAY3);
        }
    }

    fn update_tray_texts(&mut self) {
        let (lang, running) = {
            let st = self.state.lock().unwrap();
            (
                st.settings.language.clone(),
                st.server_pid.map(win::pid_alive).unwrap_or(false),
            )
        };
        let _ = self._tray.set_tooltip(Some(loc::t(&lang, "tray_tip")));
        self.mi_show.set_text(loc::t(&lang, "menu_show"));
        self.mi_toggle
            .set_text(loc::t(&lang, if running { "btn_stop" } else { "btn_start" }));
        self.mi_settings.set_text(loc::t(&lang, "btn_settings"));
        self.mi_exit.set_text(loc::t(&lang, "btn_exit"));
        self.last_menu_running = Some(running);
        self.last_menu_lang = lang;
    }

    fn apply_settings(&mut self, d: &Draft, ctx: &egui::Context) {
        let auto;
        let restart_pid;
        {
            let mut st = self.state.lock().unwrap();
            let was_running = st.server_pid.map(win::pid_alive).unwrap_or(false);
            // формат/качество камеры «зашиваются» при старте сервера —
            // при изменении и работающем сервере перезапускаем его
            let cam_changed = st.settings.cam_aspect != d.cam_aspect
                || st.settings.cam_quality != d.cam_quality;
            st.settings.auto_start = d.auto_start;
            st.settings.start_minimized = d.start_minimized;
            st.settings.minimize_to_tray = d.minimize_to_tray;
            st.settings.auto_start_server = d.auto_start_server;
            st.settings.language = d.language.clone();
            st.settings.cam_aspect = d.cam_aspect.clone();
            st.settings.cam_quality = d.cam_quality.clone();
            let sp = self.target.join("settings.json");
            let _ = st.settings.save(&sp);
            auto = st.settings.auto_start;
            restart_pid = if cam_changed && was_running {
                st.server_pid.take()
            } else {
                None
            };
            append_log(
                &mut st,
                if auto { "log_saved_auto" } else { "log_saved" },
                &[],
                GREEN3,
            );
        }
        set_autostart(auto);
        self.update_tray_texts();
        if let Some(pid) = restart_pid {
            // остановка старого и запуск нового — в фоне, UI не блокируем
            let state2 = self.state.clone();
            let ctx2 = ctx.clone();
            let base2 = self.base_dir.clone();
            let target2 = self.target.clone();
            std::thread::spawn(move || {
                if win::pid_alive(pid) {
                    let pid_s = pid.to_string();
                    let _ = cmd_hidden("taskkill", &["/PID", pid_s.as_str(), "/T", "/F"]).status();
                    win::wait_pid_exit(pid, 3000);
                }
                start_server(&state2, &ctx2, &base2, &target2);
            });
        }
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.first_frame {
            install_fonts(&ctx);
            self.on_first_frame(&ctx);
        }
        self.handle_pending(&ctx);
        self.handle_close(&ctx);

        let state = self.state.clone();
        let mut saved_draft: Option<Draft> = None;
        let mut r_toggle: Option<egui::Response> = None;
        let mut r_preview: Option<egui::Response> = None;
        let mut r_coffee: Option<egui::Response> = None;
        let mut r_settings: Option<egui::Response> = None;
        let mut r_exit: Option<egui::Response> = None;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(BG))
            .show(ui, |ui: &mut egui::Ui| {
                // --- снимок состояния ---
                let snap = {
                    let st = state.lock().unwrap();
                    let lang = st.settings.language.clone();
                    let server_args: Vec<&str> = st.state_args.iter().map(|s| s.as_str()).collect();
                    let phone_args: Vec<&str> = st.phone_args.iter().map(|s| s.as_str()).collect();
                    let cam_args: Vec<&str> = st.cam_args.iter().map(|s| s.as_str()).collect();
                    let stats_args: Vec<&str> = st.stats_args.iter().map(|s| s.as_str()).collect();
                    let log_text = st
                        .log_entries
                        .iter()
                        .map(|(k, a)| {
                            let av: Vec<&str> = a.iter().map(|s| s.as_str()).collect();
                            loc::f(&lang, k, &av)
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Snap {
                        lang: lang.clone(),
                        server_text: loc::f(&lang, &st.state_key, &server_args),
                        server_color: rgb3(st.state_color),
                        phone_text: loc::f(&lang, &st.phone_key, &phone_args),
                        phone_color: rgb3(st.phone_color),
                        cam_text: loc::f(&lang, &st.cam_key, &cam_args),
                        cam_color: rgb3(st.cam_color),
                        stats_text: loc::f(&lang, &st.stats_key, &stats_args),
                        log_text,
                        log_color: rgb3(st.log_color),
                        qr: st.qr.clone(),
                        busy: st.busy.clone(),
                        settings_open: st.settings_open,
                        running: st.server_pid.map(win::pid_alive).unwrap_or(false),
                    }
                };

                // вуаль/диалог блокируют клики — кнопки не рисуем
                let interactive = snap.busy.is_none() && !snap.settings_open;

                // --- блок состояния сервера ---
                panel_rect(
                    ui,
                    Rect::from_min_size(egui::pos2(16.0, 12.0), Vec2::new(668.0, 64.0)),
                );
                label_at(
                    ui,
                    egui::pos2(28.0, 20.0),
                    &snap.server_text,
                    16.0,
                    snap.server_color,
                    true,
                );
                label_at(
                    ui,
                    egui::pos2(28.0, 50.0),
                    &snap.cam_text,
                    13.0,
                    snap.cam_color,
                    false,
                );

                // --- блок QR-кода ---
                panel_rect(
                    ui,
                    Rect::from_min_size(egui::pos2(16.0, 84.0), Vec2::new(668.0, 116.0)),
                );
                label_at(
                    ui,
                    egui::pos2(28.0, 92.0),
                    loc::t(&snap.lang, "qr_title").as_str(),
                    11.0,
                    GRAY,
                    true,
                );
                match &snap.qr {
                    Some(img) => {
                        let tex =
                            ctx.load_texture("pc_qr", img.clone(), egui::TextureOptions::LINEAR);
                        ui.put(
                            Rect::from_min_size(egui::pos2(310.0, 114.0), Vec2::splat(80.0)),
                            egui::Image::new(&tex).max_width(80.0).max_height(80.0),
                        );
                    }
                    None => {
                        let r = Rect::from_min_size(egui::pos2(40.0, 128.0), Vec2::new(620.0, 32.0));
                        ui.painter().text(
                            r.center(),
                            Align2::CENTER_CENTER,
                            loc::t(&snap.lang, "addr_note"),
                            font(13.0, false),
                            GRAY,
                        );
                    }
                }

                // --- телефон и статистика ---
                label_at(
                    ui,
                    egui::pos2(16.0, 208.0),
                    &snap.phone_text,
                    13.0,
                    snap.phone_color,
                    false,
                );
                label_at(ui, egui::pos2(16.0, 234.0), &snap.stats_text, 11.0, GRAY, false);

                // --- журнал ---
                panel_rect(
                    ui,
                    Rect::from_min_size(egui::pos2(16.0, 260.0), Vec2::new(668.0, 140.0)),
                );
                let _ = ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_size(
                            egui::pos2(26.0, 268.0),
                            Vec2::new(648.0, 124.0),
                        ))
                        .layout(egui::Layout::top_down(egui::Align::LEFT)),
                    |ui: &mut egui::Ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(snap.log_text.as_str())
                                    .size(11.0)
                                    .color(snap.log_color),
                            )
                            .wrap(),
                        )
                    },
                );

                // --- кнопки нижнего ряда ---
                if interactive {
                    let lang = snap.lang.clone();
                    r_toggle = Some(ui.put(
                        Rect::from_min_size(egui::pos2(16.0, 410.0), Vec2::new(180.0, 36.0)),
                        |ui: &mut egui::Ui| {
                            dark_button(
                                ui,
                                loc::t(&lang, if snap.running { "btn_stop" } else { "btn_start" })
                                    .as_str(),
                                Some(GREEN),
                            )
                        },
                    ));
                    r_preview = Some(ui.put(
                        Rect::from_min_size(egui::pos2(206.0, 410.0), Vec2::new(140.0, 36.0)),
                        |ui: &mut egui::Ui| dark_button(ui, loc::t(&lang, "btn_preview").as_str(), None),
                    ));
                    r_coffee = Some(ui.put(
                        Rect::from_min_size(egui::pos2(356.0, 410.0), Vec2::new(160.0, 36.0)),
                        |ui: &mut egui::Ui| dark_button(ui, loc::t(&lang, "btn_coffee").as_str(), Some(YELLOW)),
                    ));
                    r_settings = Some(ui.put(
                        Rect::from_min_size(egui::pos2(526.0, 410.0), Vec2::new(100.0, 36.0)),
                        |ui: &mut egui::Ui| dark_button(ui, loc::t(&lang, "btn_settings").as_str(), None),
                    ));
                    r_exit = Some(ui.put(
                        Rect::from_min_size(egui::pos2(636.0, 410.0), Vec2::new(48.0, 36.0)),
                        |ui: &mut egui::Ui| dark_button(ui, loc::t(&lang, "btn_exit").as_str(), None),
                    ));
                }

                // --- вуаль индикатора ---
                if let Some(text) = &snap.busy {
                    let all = ui.max_rect();
                    ui.painter().rect(all, CornerRadius::ZERO, VEIL, Stroke::NONE, StrokeKind::Inside);
                    // колесо из 12 точек: позиции фиксированы, яркость зависит от «свежести»
                    let head = (SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                        / 50)
                        .rem_euclid(12) as usize;
                    let cx = all.center().x;
                    let cy = all.center().y - 22.0;
                    for k in 0..12usize {
                        let a =
                            std::f64::consts::TAU * k as f64 / 12.0 - std::f64::consts::FRAC_PI_2;
                        let idx = (k + 24 - head) % 12;
                        let alpha = 35 + (220 * (11 - idx) / 11) as u8;
                        let c = Color32::from_rgba_unmultiplied(61, 220, 132, alpha);
                        let p = Pos2::new(cx + 16.0 * a.cos() as f32, cy + 16.0 * a.sin() as f32);
                        ui.painter().circle_filled(p, 4.0, c);
                    }
                    ui.painter().text(
                        Pos2::new(all.center().x, all.center().y + 23.0),
                        Align2::CENTER_CENTER,
                        text,
                        font(15.0, true),
                        FG,
                    );
                    ctx.request_repaint_after(Duration::from_millis(50));
                }

                // --- диалог настроек ---
                let mut st = state.lock().unwrap();
                if st.settings_open {
                    let mut d = st.draft.clone();
                    let dlg_lang = d.language.clone();
                    ui.painter().rect(
                        ui.max_rect(),
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(17, 19, 24, 215),
                        Stroke::NONE,
                        StrokeKind::Inside,
                    );
                    let panel =
                        Rect::from_min_size(egui::pos2(120.0, 88.0), Vec2::new(460.0, 358.0));
                    ui.painter().rect(
                        panel.shrink(0.5),
                        CornerRadius::same(10),
                        BG,
                        Stroke::new(1.0, PANEL_BORDER),
                        StrokeKind::Outside,
                    );
                    let mut save = false;
                    let mut cancel = false;
                    ui.put(
                        Rect::from_min_size(panel.min + Vec2::new(16.0, 16.0), Vec2::new(420.0, 24.0)),
                        |ui: &mut egui::Ui| dark_checkbox(ui, loc::t(&dlg_lang, "set_autostart").as_str(), &mut d.auto_start),
                    );
                    ui.put(
                        Rect::from_min_size(panel.min + Vec2::new(16.0, 44.0), Vec2::new(420.0, 24.0)),
                        |ui: &mut egui::Ui| dark_checkbox(ui, loc::t(&dlg_lang, "set_start_min").as_str(), &mut d.start_minimized),
                    );
                    ui.put(
                        Rect::from_min_size(panel.min + Vec2::new(16.0, 72.0), Vec2::new(420.0, 24.0)),
                        |ui: &mut egui::Ui| dark_checkbox(ui, loc::t(&dlg_lang, "set_min_tray").as_str(), &mut d.minimize_to_tray),
                    );
                    ui.put(
                        Rect::from_min_size(panel.min + Vec2::new(16.0, 100.0), Vec2::new(420.0, 24.0)),
                        |ui: &mut egui::Ui| dark_checkbox(ui, loc::t(&dlg_lang, "set_auto_server").as_str(), &mut d.auto_start_server),
                    );
                    ui.painter().text(
                        Pos2::new(panel.min.x + 16.0, panel.min.y + 146.0),
                        Align2::LEFT_CENTER,
                        loc::t(&dlg_lang, "set_language"),
                        font(13.0, false),
                        GRAY,
                    );
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                panel.min + Vec2::new(140.0, 130.0),
                                Vec2::new(200.0, 26.0),
                            ))
                            .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        |ui: &mut egui::Ui| {
                            egui::ComboBox::from_id_salt("dlg_lang")
                                .selected_text(loc::display_name(&d.language))
                                .show_ui(ui, |ui: &mut egui::Ui| {
                                    for code in loc::CODES {
                                        ui.selectable_value(
                                            &mut d.language,
                                            code.to_string(),
                                            loc::display_name(code),
                                        );
                                    }
                                })
                        },
                    );
                    // --- секция виртуальной камеры ---
                    ui.painter().line_segment(
                        [
                            Pos2::new(panel.min.x + 16.0, panel.min.y + 170.0),
                            Pos2::new(panel.min.x + 444.0, panel.min.y + 170.0),
                        ],
                        Stroke::new(1.0, PANEL_BORDER),
                    );
                    ui.painter().text(
                        Pos2::new(panel.min.x + 16.0, panel.min.y + 194.0),
                        Align2::LEFT_CENTER,
                        loc::t(&dlg_lang, "set_cam_format"),
                        font(13.0, false),
                        GRAY,
                    );
                    let (dw, dh) = cam_dims(&d.cam_aspect, &d.cam_quality);
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                panel.min + Vec2::new(140.0, 180.0),
                                Vec2::new(240.0, 26.0),
                            ))
                            .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        |ui: &mut egui::Ui| {
                            egui::ComboBox::from_id_salt("dlg_aspect")
                                .selected_text(format!("{} · {}×{}", d.cam_aspect, dw, dh))
                                .show_ui(ui, |ui: &mut egui::Ui| {
                                    for a in ASPECTS {
                                        ui.selectable_value(&mut d.cam_aspect, a.to_string(), a);
                                    }
                                })
                        },
                    );
                    ui.painter().text(
                        Pos2::new(panel.min.x + 16.0, panel.min.y + 228.0),
                        Align2::LEFT_CENTER,
                        loc::t(&dlg_lang, "set_cam_quality"),
                        font(13.0, false),
                        GRAY,
                    );
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                panel.min + Vec2::new(140.0, 214.0),
                                Vec2::new(240.0, 26.0),
                            ))
                            .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        |ui: &mut egui::Ui| {
                            egui::ComboBox::from_id_salt("dlg_quality")
                                .selected_text(loc::t(&dlg_lang, quality_key(&d.cam_quality)))
                                .show_ui(ui, |ui: &mut egui::Ui| {
                                    for q in QUALITIES {
                                        ui.selectable_value(
                                            &mut d.cam_quality,
                                            q.to_string(),
                                            loc::t(&dlg_lang, quality_key(q)),
                                        );
                                    }
                                })
                        },
                    );
                    ui.painter().text(
                        Pos2::new(panel.min.x + 16.0, panel.min.y + 252.0),
                        Align2::LEFT_CENTER,
                        loc::t(&dlg_lang, "set_cam_restart"),
                        font(11.0, false),
                        GRAY,
                    );
                    let _ = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(
                                panel.min + Vec2::new(16.0, 268.0),
                                Vec2::new(428.0, 44.0),
                            ))
                            .layout(egui::Layout::top_down(egui::Align::LEFT)),
                        |ui: &mut egui::Ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(loc::t(&dlg_lang, "set_info"))
                                        .size(11.0)
                                        .color(GRAY),
                                )
                                .wrap(),
                            )
                        },
                    );
                    ui.put(
                        Rect::from_min_size(panel.min + Vec2::new(276.0, 318.0), Vec2::new(84.0, 28.0)),
                        |ui: &mut egui::Ui| {
                            let r = dark_button(ui, loc::t(&dlg_lang, "btn_save").as_str(), None);
                            if r.clicked() {
                                save = true;
                            }
                            r
                        },
                    );
                    ui.put(
                        Rect::from_min_size(panel.min + Vec2::new(364.0, 318.0), Vec2::new(80.0, 28.0)),
                        |ui: &mut egui::Ui| {
                            let r = dark_button(ui, loc::t(&dlg_lang, "btn_cancel").as_str(), None);
                            if r.clicked() {
                                cancel = true;
                            }
                            r
                        },
                    );
                    st.draft = d;
                    if save {
                        saved_draft = Some(st.draft.clone());
                        st.settings_open = false;
                    } else if cancel {
                        st.settings_open = false;
                    }
                }
            });

        // --- действия кнопок ---
        if r_toggle.map_or(false, |r| r.clicked()) {
            self.toggle_server(&ctx);
        }
        if r_preview.map_or(false, |r| r.clicked()) {
            let _ = win::shell_open(&format!("http://127.0.0.1:{}/preview", HTTP_PORT));
        }
        if r_coffee.map_or(false, |r| r.clicked()) {
            let _ = win::shell_open(COFFEE_URL);
        }
        if r_settings.map_or(false, |r| r.clicked()) {
            self.open_settings(&ctx);
        }
        if r_exit.map_or(false, |r| r.clicked()) {
            self.exit_app(&ctx);
        }

        if let Some(d) = saved_draft {
            self.apply_settings(&d, &ctx);
        }

        // --- текст меню трея при смене языка/состояния ---
        {
            let st = state.lock().unwrap();
            let lang = st.settings.language.clone();
            let running = st.server_pid.map(win::pid_alive).unwrap_or(false);
            if self.last_menu_running != Some(running) || self.last_menu_lang != lang {
                drop(st);
                self.update_tray_texts();
            }
        }
    }
}

struct Snap {
    lang: String,
    server_text: String,
    server_color: Color32,
    phone_text: String,
    phone_color: Color32,
    cam_text: String,
    cam_color: Color32,
    stats_text: String,
    log_text: String,
    log_color: Color32,
    qr: Option<egui::ColorImage>,
    busy: Option<String>,
    settings_open: bool,
    running: bool,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base_dir = exe_dir();
    let target = local_appdata().join(TARGET_DIR_NAME);

    // необработанная паника пишется в файл — иначе окно гаснет молча
    std::panic::set_hook(Box::new(|p| {
        let dir = local_appdata().join(TARGET_DIR_NAME);
        let _ = std::fs::create_dir_all(&dir);
        let mut msg = format!("{}", p);
        if let Some(loc) = p.location() {
            msg += &format!("\nat {}:{}:{}", loc.file(), loc.line(), loc.column());
        }
        let _ = std::fs::write(dir.join("crash.log"), msg);
    }));

    let arg0 = args
        .first()
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    let settings_path = target.join("settings.json");
    let settings = Settings::load(&settings_path);
    let lang = settings.language.clone();
    let start_minimized = settings.start_minimized;

    if arg0 == "/uninstall" {
        uninstall(&target, &lang);
        return;
    }

    // один экземпляр за раз
    if win::instance_mutex("PhoneCamInstance").is_none() {
        win::msg_box(
            &loc::t(&lang, "msg_running"),
            "Phone Cam",
            win::MB_OK | win::MB_ICONINFORMATION,
        );
        return;
    }
    // ручка mutex намеренно не закрывается (живёт до выхода процесса)

    let icon = load_icon_data(&base_dir);
    let state = Arc::new(Mutex::new(UiState::new(settings)));
    let stop = Arc::new(AtomicBool::new(false));

    // трей + меню
    let tray_icon = tray_icon::Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height)
        .expect("иконка трея");
    let menu = muda::Menu::new();
    let mi_show = muda::MenuItem::with_id("pc_show", loc::t(&lang, "menu_show"), true, None);
    let mi_toggle = muda::MenuItem::with_id("pc_toggle", loc::t(&lang, "btn_start"), true, None);
    let mi_settings = muda::MenuItem::with_id("pc_settings", loc::t(&lang, "btn_settings"), true, None);
    let mi_exit = muda::MenuItem::with_id("pc_exit", loc::t(&lang, "btn_exit"), true, None);
    let sep = muda::PredefinedMenuItem::separator();
    let _ = menu.append(&mi_show);
    let _ = menu.append(&mi_toggle);
    let _ = menu.append(&mi_settings);
    let _ = menu.append(&sep);
    let _ = menu.append(&mi_exit);
    let tray = tray_icon::TrayIconBuilder::new()
        .with_tooltip(loc::t(&lang, "tray_tip"))
        .with_icon(tray_icon)
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(false)
        .build()
        .expect("трей-иконка не создана");

    let ctx = egui::Context::default();

    // watcher: двойной клик по трею — показать окно
    {
        let state_w = state.clone();
        let ctx_w = ctx.clone();
        let stop_w = stop.clone();
        std::thread::spawn(move || loop {
            if stop_w.load(Ordering::Relaxed) {
                break;
            }
            match tray_icon::TrayIconEvent::receiver().recv() {
                Ok(tray_icon::TrayIconEvent::DoubleClick { .. }) => {
                    state_w.lock().unwrap().pending = Some(Pending::Show);
                    ctx_w.request_repaint();
                }
                Ok(_) => {}
                Err(_) => break,
            }
        });
    }
    // watcher: пункты меню трея
    {
        let state_w = state.clone();
        let ctx_w = ctx.clone();
        let stop_w = stop.clone();
        std::thread::spawn(move || loop {
            if stop_w.load(Ordering::Relaxed) {
                break;
            }
            match muda::MenuEvent::receiver().recv() {
                Ok(ev) => {
                    let p = match ev.id.0.as_str() {
                        "pc_show" => Pending::Show,
                        "pc_toggle" => Pending::ToggleServer,
                        "pc_settings" => Pending::OpenSettings,
                        "pc_exit" => Pending::Exit,
                        _ => continue,
                    };
                    state_w.lock().unwrap().pending = Some(p);
                    ctx_w.request_repaint();
                }
                Err(_) => break,
            }
        });
    }
    // опрос сервера
    {
        let state_p = state.clone();
        let ctx_p = ctx.clone();
        let stop_p = stop.clone();
        std::thread::spawn(move || poll_loop(state_p, ctx_p, stop_p));
    }

    let start_hidden = start_minimized || arg0 == "/autostart";
    let demo_overlay = arg0 == "/demo-overlay";
    let demo_settings = arg0 == "/demo-settings";

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Phone Cam")
        .with_inner_size(Vec2::new(700.0, 460.0))
        .with_resizable(false)
        .with_icon(icon);
    if demo_overlay {
        viewport = viewport.with_always_on_top();
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let st = state.clone();
    let base2 = base_dir.clone();
    let target2 = target.clone();
    let stop2 = stop.clone();
    let res = eframe::run_native_ext(
        "PhoneCam",
        options,
        Some(ctx),
        Box::new(move |_cc| {
            Ok(Box::new(App {
                state: st,
                base_dir: base2,
                target: target2,
                stop: stop2,
                _tray: tray,
                _menu: menu,
                mi_show,
                mi_toggle,
                mi_settings,
                mi_exit,
                last_menu_running: None,
                last_menu_lang: String::new(),
                demo_overlay,
                demo_settings,
                start_hidden,
                first_frame: true,
            }))
        }),
    );
    if let Err(e) = res {
        let dir = local_appdata().join(TARGET_DIR_NAME);
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("crash.log"), format!("eframe error: {}", e));
        std::process::exit(1);
    }
}