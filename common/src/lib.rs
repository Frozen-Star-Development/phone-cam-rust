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
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            auto_start: false,
            start_minimized: false,
            minimize_to_tray: true,
            auto_start_server: true,
            language: "ru".to_string(),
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

impl Settings {
    pub fn load(path: &std::path::Path) -> Settings {
        let mut s = Settings::default();
        if let Ok(txt) = std::fs::read_to_string(path) {
            s.auto_start = json_bool(&txt, "autoStart", false);
            s.start_minimized = json_bool(&txt, "startMinimized", false);
            s.minimize_to_tray = json_bool(&txt, "minimizeToTray", true);
            s.auto_start_server = json_bool(&txt, "autoStartServer", true);
            s.language = json_str(&txt, "language", "ru");
        }
        if !loc::CODES.contains(&s.language.as_str()) {
            s.language = "ru".to_string();
        }
        s
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let json = format!(
            "{{\n  \"autoStart\": {},\n  \"startMinimized\": {},\n  \"minimizeToTray\": {},\n  \"autoStartServer\": {},\n  \"language\": \"{}\"\n}}\n",
            b2s(self.auto_start),
            b2s(self.start_minimized),
            b2s(self.minimize_to_tray),
            b2s(self.auto_start_server),
            self.language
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