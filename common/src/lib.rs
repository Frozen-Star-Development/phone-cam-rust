// PhoneCam — общий код: константы, настройки, локализация, Win32-хелперы.
pub mod loc;
pub mod win;

/// Имя виртуальной камеры в системе (DirectShow FriendlyName).
pub const CAM_NAME: &str = "Phone Cam";
/// CLSID виртуальной камеры (тот же, что у встроенной камеры OBS).
pub const CLSID: &str = "{A3FCE0F5-3493-419F-958A-ABA1250EC20B}";
/// Категория DirectShow "Video input devices".
pub const CATEGORY_VIDEO_IN: &str = "{860BB310-5D01-11D0-BD3B-00A0C911CE86}";
/// Имя правила брандмауэра.
pub const RULE_NAME: &str = "PhoneCam";
/// Имя значения автозапуска в HKCU\...\Run.
pub const RUN_VALUE_NAME: &str = "PhoneCam";
/// Папка установки в %LOCALAPPDATA%.
pub const TARGET_DIR_NAME: &str = "PhoneCam";
/// HTTP-порт сервера.
pub const HTTP_PORT: u16 = 8444;
/// HTTPS-порт сервера.
pub const HTTPS_PORT: u16 = 8443;
/// Код выхода сервера с просьбой к лончеру перезапустить его
/// (например, формат камеры изменён с телефона — он фиксируется на старте).
pub const RESTART_CODE: u32 = 42;

/// Файл-маркер «сервер просит перезапуск»: пишется перед выходом сервера,
/// читается и удаляется лончером (надёжнее кода выхода — объект процесса
/// может уже не открываться).
pub fn restart_marker_path() -> std::path::PathBuf {
    local_appdata().join(TARGET_DIR_NAME).join("restart.requested")
}
/// Ссылка кнопки «Разработчику на кофе».
pub const COFFEE_URL: &str = "https://messenger.sbrf.ru/sl/WIXgV4FgxXPzsFTqA";

/// Имена exe-файлов (совпадают с установщиком).
pub const LAUNCHER_EXE: &str = "Phone Cam.exe";
pub const SERVER_EXE: &str = "Phone Cam server.exe";

/// Настройки из settings.json рядом с лончером.
#[derive(Clone)]
pub struct Settings {
    pub auto_start: bool,
    pub start_minimized: bool,
    pub minimize_to_tray: bool,
    pub auto_start_server: bool,
    pub language: String,
    /// Соотношение сторон виртуальной камеры: "16:9" | "4:3" | "1:1" | "9:16".
    pub cam_aspect: String,
    /// Разрешение виртуальной камеры "WxH" (задаётся с телефона).
    pub cam_res: String,
    /// Частота кадров виртуальной камеры: 10 | 20 | 30.
    pub cam_fps: u32,
}

/// Доступные соотношения сторон виртуальной камеры.
pub const ASPECTS: [&str; 4] = ["16:9", "4:3", "1:1", "9:16"];
/// Доступные частоты кадров.
pub const FPS_OPTIONS: [u32; 3] = [10, 20, 30];

/// Разрешения захвата/камеры под соотношение сторон (144p–1080p; даются на
/// странице телефона). Все размеры чётные (NV12).
pub fn res_options(aspect: &str) -> &'static [&'static str] {
    match aspect {
        "4:3" => &["192x144", "320x240", "480x360", "640x480", "960x720", "1440x1080"],
        "1:1" => &["144x144", "240x240", "360x360", "480x480", "720x720", "1080x1080"],
        "9:16" => &["144x256", "240x426", "360x640", "480x854", "720x1280", "1080x1920"],
        _ => &["256x144", "426x240", "640x360", "854x480", "1280x720", "1920x1080"],
    }
}

/// Разрешение по умолчанию для формата.
pub fn default_res(aspect: &str) -> &'static str {
    match aspect {
        "4:3" => "960x720",
        "1:1" => "720x720",
        "9:16" => "720x1280",
        _ => "1280x720",
    }
}

/// Разобрать "WxH" в пару (чётные, разумный максимум). None — некорректно.
pub fn parse_res(s: &str) -> Option<(u32, u32)> {
    let mut it = s.split('x');
    let w: u32 = it.next()?.trim().parse().ok()?;
    let h: u32 = it.next()?.trim().parse().ok()?;
    if it.next().is_some() || w == 0 || h == 0 || w > 8192 || h > 8192 || w % 2 != 0 || h % 2 != 0 {
        None
    } else {
        Some((w, h))
    }
}

/// Соотношение сторон разрешения (для проверки совместимости с форматом).
pub fn res_ratio(w: u32, h: u32) -> f64 {
    w as f64 / h as f64
}

/// Качество JPEG потока телефон→сервер (фиксированное, среднее).
pub const JPEG_Q: f64 = 0.7;

/// Соотношение сторон по разрешению (ближайшее из ASPECTS).
pub fn aspect_of(w: u32, h: u32) -> &'static str {
    let r = w as f64 / h as f64;
    if (r - 4.0 / 3.0).abs() < 0.01 {
        "4:3"
    } else if (r - 1.0).abs() < 0.01 {
        "1:1"
    } else if (r - 9.0 / 16.0).abs() < 0.01 {
        "9:16"
    } else {
        "16:9"
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            auto_start: false,
            start_minimized: false,
            minimize_to_tray: true,
            auto_start_server: true,
            language: "ru".to_string(),
            cam_aspect: "16:9".to_string(),
            cam_res: "1280x720".to_string(),
            cam_fps: 20,
        }
    }
}

/// Простой поиск булева поля в JSON без зависимостей (как в C#-версии).
fn json_bool(txt: &str, key: &str, def: bool) -> bool {
    let pat = format!("\"{}\"", key);
    if let Some(i) = txt.find(&pat) {
        let rest = &txt[i + pat.len()..];
        if let Some(j) = rest.find(':') {
            let v = rest[j + 1..].trim_start();
            if v.starts_with("true") {
                return true;
            }
            if v.starts_with("false") {
                return false;
            }
        }
    }
    def
}

/// Простой поиск строкового поля в JSON.
fn json_str(txt: &str, key: &str, def: &str) -> String {
    let pat = format!("\"{}\"", key);
    if let Some(i) = txt.find(&pat) {
        let rest = &txt[i + pat.len()..];
        if let Some(j) = rest.find(':') {
            let v = rest[j + 1..].trim_start();
            if v.starts_with('"') {
                if let Some(end) = v[1..].find('"') {
                    return v[1..end + 1].to_string();
                }
            }
        }
    }
    def.to_string()
}

/// Простой поиск целого поля в JSON.
fn json_u32(txt: &str, key: &str, def: u32) -> u32 {
    let pat = format!("\"{}\"", key);
    if let Some(i) = txt.find(&pat) {
        let rest = &txt[i + pat.len()..];
        if let Some(j) = rest.find(':') {
            let v = rest[j + 1..].trim_start();
            let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u32>() {
                return n;
            }
        }
    }
    def
}

impl Settings {
    pub fn load(path: &std::path::Path) -> Settings {
        let mut s = Settings::default();
        if let Ok(txt) = std::fs::read_to_string(path) {
            s.auto_start = json_bool(&txt, "autoStart", false);
            s.start_minimized = json_bool(&txt, "startMinimized", false);
            s.minimize_to_tray = json_bool(&txt, "minimizeToTray", true);
            s.auto_start_server = json_bool(&txt, "autoStartServer", true);
            s.language = json_str(&txt, "language", "ru");
            s.cam_aspect = json_str(&txt, "camAspect", "16:9");
            s.cam_res = json_str(&txt, "camRes", "1280x720");
            s.cam_fps = json_u32(&txt, "camFps", 20);
        }
        if !loc::CODES.contains(&s.language.as_str()) {
            s.language = "ru".to_string();
        }
        if !ASPECTS.contains(&s.cam_aspect.as_str()) {
            s.cam_aspect = "16:9".to_string();
        }
        // разрешение должно парситься и соответствовать формату — иначе дефолт
        let ok = parse_res(&s.cam_res)
            .map(|(w, h)| {
                let target = match s.cam_aspect.as_str() {
                    "4:3" => 4.0 / 3.0,
                    "1:1" => 1.0,
                    "9:16" => 9.0 / 16.0,
                    _ => 16.0 / 9.0,
                };
                (res_ratio(w, h) - target).abs() < 0.02 * target
            })
            .unwrap_or(false);
        if !ok {
            s.cam_res = default_res(&s.cam_aspect).to_string();
        }
        if !FPS_OPTIONS.contains(&s.cam_fps) {
            s.cam_fps = 20;
        }
        s
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let json = format!(
            "{{\n  \"autoStart\": {},\n  \"startMinimized\": {},\n  \"minimizeToTray\": {},\n  \"autoStartServer\": {},\n  \"language\": \"{}\",\n  \"camAspect\": \"{}\",\n  \"camRes\": \"{}\",\n  \"camFps\": {}\n}}\n",
            b2s(self.auto_start),
            b2s(self.start_minimized),
            b2s(self.minimize_to_tray),
            b2s(self.auto_start_server),
            self.language,
            self.cam_aspect,
            self.cam_res,
            self.cam_fps
        );
        std::fs::write(path, json)
    }
}

fn b2s(b: bool) -> &'static str {
    if b {
        "true"
    } else {
        "false"
    }
}

/// Папка %LOCALAPPDATA% (без зависимостей от crates).
pub fn local_appdata() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// Каталог самого исполняемого файла.
pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}