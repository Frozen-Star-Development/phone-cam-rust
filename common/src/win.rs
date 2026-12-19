// Минимальные Win32-вызовы (реестр, MessageBox, процессы, Shell) без внешних crate.
use std::os::raw::c_void;

pub const MB_OK: u32 = 0;
pub const MB_YESNO: u32 = 0x04;
pub const MB_ICONINFORMATION: u32 = 0x40;
pub const MB_ICONWARNING: u32 = 0x30;
pub const MB_ICONERROR: u32 = 0x10;
pub const IDYES: i32 = 6;

// Оставляется для совместимости сигнатур (reg-операции идут через reg.exe).
pub const HKCU: *mut c_void = 0xFFFF_FFFF_8000_0002usize as *mut c_void;

#[link(name = "user32")]
extern "C" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, typ: u32) -> i32;
}

#[link(name = "kernel32")]
extern "C" {
    fn CreateMutexW(sa: *mut c_void, initially_owned: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn TerminateProcess(handle: *mut c_void, code: u32) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

#[link(name = "psapi")]
extern "C" {
    fn EnumProcesses(pids: *mut u32, cb: u32, returned: *mut u32) -> i32;
}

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

pub const ERROR_ALREADY_EXISTS: u32 = 183;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Сообщения Windows. Возвращает код нажатой кнопки (IDYES = 6).
pub fn msg_box(text: &str, caption: &str, flags: u32) -> i32 {
    let t = wide(text);
    let c = wide(caption);
    unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags) }
}

/// Один экземпляр приложения: именованный mutex. None — уже запущен.
pub fn instance_mutex(name: &str) -> Option<*mut c_void> {
    let n = wide(name);
    unsafe {
        let h = CreateMutexW(std::ptr::null_mut(), 1, n.as_ptr());
        if h.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(h);
            return None;
        }
        Some(h)
    }
}

/// Операции реестра через reg.exe: прямой P/Invoke к RegCreateKeyExW
/// в этом окружении нестабилен (отказ в доступе при валидном ключе),
/// reg.exe работает надёжно и даёт тот же результат, что и C#.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn reg_exe(args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new("reg");
    c.args(args);
    c.creation_flags(CREATE_NO_WINDOW);
    c.stdout(std::process::Stdio::null());
    c.stderr(std::process::Stdio::null());
    c.status().map(|s| s.success()).unwrap_or(false)
}

/// Создаёт ключ реестра и пишет значение (REG_SZ). name = None — значение по умолчанию.
pub fn reg_set(_root: *mut c_void, path: &str, name: Option<&str>, value: &str) -> bool {
    let key = format!("HKCU\\{}", path);
    let mut args: Vec<String> = vec!["add".to_string(), key];
    if let Some(n) = name {
        args.push("/v".to_string());
        args.push(n.to_string());
    }
    args.push("/d".to_string());
    args.push(value.to_string());
    args.push("/f".to_string());
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    reg_exe(&refs)
}

/// Удаляет дерево ключей реестра (как TryDeleteKey в C#).
pub fn reg_delete_tree(_root: *mut c_void, path: &str) {
    let key = format!("HKCU\\{}", path);
    let _ = reg_exe(&["delete", &key, "/f"]);
}

/// Удаляет значение реестра из ключа.
pub fn reg_delete_value(_root: *mut c_void, path: &str, name: &str) {
    let key = format!("HKCU\\{}", path);
    let _ = reg_exe(&["delete", &key, "/v", name, "/f"]);
}

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

/// Полный путь к исполняемому файлу процесса.
fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // QueryFullProcessImageNameW — через GetProcAddress не объявляем; используем прямой link
        let r = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if r == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

#[link(name = "kernel32")]
extern "C" {
    fn QueryFullProcessImageNameW(
        handle: *mut c_void,
        flags: u32,
        name: *mut u16,
        len: *mut u32,
    ) -> i32;
}

/// Убивает процессы с заданными именами exe, если их путь начинается с dir_prefix.
pub fn kill_processes_under(names: &[&str], dir_prefix: &str) {
    unsafe {
        let mut pids = [0u32; 4096];
        let mut returned = 0u32;
        if EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * 4) as u32,
            &mut returned,
        ) == 0
        {
            return;
        }
        let count = (returned as usize) / 4;
        for i in 0..count {
            let pid = pids[i];
            if let Some(path) = process_path(pid) {
                let lower = path.to_lowercase();
                let file = path
                    .rsplit('\\')
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                if names.iter().any(|n| n.to_lowercase() == file)
                    && lower.starts_with(&dir_prefix.to_lowercase())
                {
                    let h = OpenProcess(0x0000_0001 | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    // PROCESS_TERMINATE = 0x0001
                    if !h.is_null() {
                        TerminateProcess(h, 1);
                        WaitForSingleObject(h, 3000);
                        CloseHandle(h);
                    }
                }
            }
        }
    }
}

/// Убивает процесс по PID с ожиданием (для taskkill-аналога).
pub fn kill_pid(pid: u32) {
    unsafe {
        let h = OpenProcess(0x0000_0001 | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            WaitForSingleObject(h, 3000);
            CloseHandle(h);
        }
    }
}

/// Открыть URL/файл системным способом (браузер по умолчанию).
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

// ---------- жизненный цикл процессов и трей-уведомления ----------

const STILL_ACTIVE: u32 = 259;

#[link(name = "kernel32")]
extern "C" {
    fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
}

/// Процесс ещё жив (по PID).
pub fn pid_alive(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let r = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        r != 0 && code == STILL_ACTIVE
    }
}

/// Код выхода завершившегося процесса (None — недоступен).
pub fn exit_code(pid: u32) -> Option<u32> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut code = 0u32;
        let r = GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        if r != 0 {
            Some(code)
        } else {
            None
        }
    }
}

/// Ждёт выхода процесса до timeout_ms миллисекунд. True — exited.
pub fn wait_pid_exit(pid: u32, timeout_ms: u32) -> bool {
    let start = std::time::Instant::now();
    loop {
        if !pid_alive(pid) {
            return true;
        }
        if start.elapsed().as_millis() as u32 >= timeout_ms {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// Тревое balloon-уведомление через Shell_NotifyIcon (message-only окно).

#[repr(C)]
#[allow(dead_code)]
struct NOTIFYICONDATAW {
    hwnd: *mut c_void,
    uid: u32,
    flags: u32,
    callback_message: u32,
    h_icon: *mut c_void,
    sz_tip: [u16; 128],
    state: u32,
    state_mask: u32,
    sz_info: [u16; 256],
    timeout_or_version: u32,
    sz_info_title: [u16; 64],
    info_flags: u32,
    guid_item: [u8; 16],
}

type WndProcFn = extern "system" fn(*mut c_void, u32, usize, isize) -> isize;

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    wnd_proc: WndProcFn,
    cls_extra: i32,
    wnd_extra: i32,
    instance: *mut c_void,
    icon: *mut c_void,
    cursor: *mut c_void,
    background: *mut c_void,
    menu: *mut c_void,
    cursor_small: *mut c_void,
    class_name: *const u16,
    icon_small: *mut c_void,
}

#[link(name = "user32")]
extern "C" {
    fn RegisterClassExW(cls: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        cls: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        inst: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize;
}

#[link(name = "shell32")]
extern "C" {
    fn Shell_NotifyIconW(msg: u32, data: *const NOTIFYICONDATAW) -> i32;
}

extern "system" fn balloon_wnd_proc(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn copy_wide(dst: &mut [u16], src: &str) {
    let w = wide(src);
    for (i, ch) in dst.iter_mut().enumerate() {
        *ch = w.get(i).copied().unwrap_or(0);
    }
}

/// Показывает тревое balloon-уведомление. Блокирует на timeout+500мс —
/// вызывать из отдельного потока.
pub fn balloon_hint(title: &str, body: &str, timeout_ms: u32) {
    unsafe {
        let class_name = wide("PhoneCamBalloonWnd");
        let cls = WNDCLASSEXW {
            cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            wnd_proc: balloon_wnd_proc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: std::ptr::null_mut(),
            icon: std::ptr::null_mut(),
            cursor: std::ptr::null_mut(),
            background: std::ptr::null_mut(),
            menu: std::ptr::null_mut(),
            cursor_small: std::ptr::null_mut(),
            class_name: class_name.as_ptr(),
            icon_small: std::ptr::null_mut(),
        };
        RegisterClassExW(&cls);
        // HWND_MESSAGE = (HWND)-3: окно только для уведомлений, без UI
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            (-3isize) as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.hwnd = hwnd;
        nid.uid = 1;
        // NIF_MESSAGE | NIF_TIP | NIF_INFO
        nid.flags = 0x1 | 0x4 | 0x10;
        nid.callback_message = 0x8001;
        copy_wide(&mut nid.sz_tip, "Phone Cam");
        copy_wide(&mut nid.sz_info, body);
        copy_wide(&mut nid.sz_info_title, title);
        nid.timeout_or_version = timeout_ms;
        // NIIF_INFO
        nid.info_flags = 0x1;
        Shell_NotifyIconW(0, &nid); // NIM_ADD
        std::thread::sleep(std::time::Duration::from_millis(timeout_ms as u64 + 500));
        Shell_NotifyIconW(2, &nid); // NIM_DELETE
        DestroyWindow(hwnd);
    }
}