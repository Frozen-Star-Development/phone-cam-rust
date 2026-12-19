// Минимальные Win32-вызовы без внешних crate-зависимостей.
use std::os::raw::c_void;

#[repr(C)]
pub struct SYSTEMTIME {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub seconds: u16,
    pub milliseconds: u16,
}

#[link(name = "kernel32")]
extern "C" {
    pub fn GetLocalTime(lp: *mut SYSTEMTIME);
}

/// Текущее локальное время как «HH:MM:SS» (для строк журнала).
pub fn hms() -> String {
    unsafe {
        let mut t = std::mem::zeroed::<SYSTEMTIME>();
        GetLocalTime(&mut t);
        format!(
            "{:02}:{:02}:{:02}",
            t.hour, t.minute, t.seconds
        )
    }
}

// Открывает ссылку/файл системным способом (браузер по умолчанию).
#[link(name = "shell32")]
extern "C" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> isize;
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Открыть URL/файл браузером/проводником (SE_SHOWNORMAL = 1).
#[allow(dead_code)]
pub fn shell_open(target: &str) -> bool {
    let t = wide(target);
    let op = wide("open");
    unsafe {
        let r = ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            t.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
        r > 32
    }
}