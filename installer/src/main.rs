// PhoneCam — единый установщик и деинсталлятор (порт PhoneCamInstaller.cs).
//
// Режимы:
//   PhoneCamSetup.exe                 — установка в %LOCALAPPDATA%\PhoneCam
//   PhoneCamSetup.exe /target:папка   — установка в другую папку (для проверок)
//   PhoneCamSetup.exe /uninstall      — полное удаление: файлы, DLL, реестр, ярлыки, автозапуск
//   /silent                           — без диалогов (для проверок)
//
// Payload встраивается на этапе сборки из каталога dist (переменная PC_PAYLOAD).
// Uninstall.exe — копия самого себя (режим /uninstall), отдельно встраивать не нужно.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::win;

const CREATE_NO_WINDOW: u32 = 0x08000000;

static LAUNCHER_EXE: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/PhoneCam.exe"));
static SERVER_EXE: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/server.exe"));
static PHONE_HTML: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/phone.html"));
static PREVIEW_HTML: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/preview.html"));
static ICO: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/phonecam.ico"));
static README: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/README.md"));
static DLL64: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/obs64.dll"));
static DLL32: &[u8] = include_bytes!(concat!(env!("PAYLOAD_DIR"), "/obs32.dll"));

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut target = common::local_appdata().join(common::TARGET_DIR_NAME);
    let mut silent = false;
    for a in &args {
        let al = a.to_lowercase();
        if al == "/silent" {
            silent = true;
        } else if al.starts_with("/target:") {
            target = PathBuf::from(a[8..].trim_end_matches('\\'));
        }
    }
    let uninstall = args.iter().any(|a| a.to_lowercase() == "/uninstall");

    let result = if uninstall {
        uninstall_run(&target, silent)
    } else {
        install_run(&target, silent)
    };
    match result {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            if !silent {
                win::msg_box(
                    &format!("Ошибка Phone Cam Setup: {}", e),
                    "Phone Cam",
                    win::MB_OK | win::MB_ICONERROR,
                );
            }
            std::process::exit(1);
        }
    }
}

// ---------- установка ----------

fn install_run(target: &Path, silent: bool) -> Result<(), String> {
    let target_s = target.to_string_lossy().to_string();
    kill_running_under(target);
    fs::create_dir_all(target).map_err(|e| e.to_string())?;

    write_file(&target.join(common::LAUNCHER_EXE), LAUNCHER_EXE)?;
    write_file(&target.join(common::SERVER_EXE), SERVER_EXE)?;
    write_file(&target.join("phone.html"), PHONE_HTML)?;
    write_file(&target.join("preview.html"), PREVIEW_HTML)?;
    write_file(&target.join("phonecam.ico"), ICO)?;
    write_file(&target.join("README.md"), README)?;

    // Uninstall.exe — копия текущего исполняемого файла
    let self_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let self_bytes = fs::read(&self_exe).map_err(|e| e.to_string())?;
    write_file(&target.join("Uninstall.exe"), &self_bytes)?;

    let dll_dir = target.join("dll");
    fs::create_dir_all(&dll_dir).map_err(|e| e.to_string())?;
    write_file(&dll_dir.join("obs-virtualcam-module64.dll"), DLL64)?;
    write_file(&dll_dir.join("obs-virtualcam-module32.dll"), DLL32)?;

    register_camera(target)?;
    try_firewall("add");

    // ярлыки только для «настоящей» установки, иначе тесты засорят рабочий стол
    let real_target = common::local_appdata().join(common::TARGET_DIR_NAME);
    if paths_eq(target, &real_target) {
        make_shortcut(
            &desktop_dir().join("Phone Cam.lnk"),
            &target.join(common::LAUNCHER_EXE),
            target,
            &target.join("phonecam.ico"),
        );
        make_shortcut(
            &programs_dir().join("Phone Cam.lnk"),
            &target.join(common::LAUNCHER_EXE),
            target,
            &target.join("phonecam.ico"),
        );
    }

    if !silent {
        let r = win::msg_box(
            &format!(
                "Phone Cam установлен в:\n{}\n\nЗапустить Phone Cam сейчас?",
                target_s
            ),
            "Phone Cam",
            win::MB_YESNO | win::MB_ICONINFORMATION,
        );
        if r == win::IDYES {
            launch(&target.join(common::LAUNCHER_EXE), target);
        }
    }
    Ok(())
}

fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    fs::write(path, data).map_err(|e| format!("{}: {}", path.display(), e))
}

fn register_camera(target: &Path) -> Result<(), String> {
    let dst64 = target.join("dll").join("obs-virtualcam-module64.dll");
    let dst32 = target.join("dll").join("obs-virtualcam-module32.dll");
    let clsid = common::CLSID;
    let cat = common::CATEGORY_VIDEO_IN;
    let name = common::CAM_NAME;

    win::reg_set(win::HKCU, &format!("Software\\Classes\\CLSID\\{}", clsid), None, name);
    win::reg_set(
        win::HKCU,
        &format!("Software\\Classes\\CLSID\\{}\\InprocServer32", clsid),
        None,
        &dst64.to_string_lossy(),
    );
    win::reg_set(
        win::HKCU,
        &format!("Software\\Classes\\CLSID\\{}\\InprocServer32", clsid),
        Some("ThreadingModel"),
        "Both",
    );
    win::reg_set(
        win::HKCU,
        &format!("Software\\Classes\\WOW6432Node\\CLSID\\{}", clsid),
        None,
        name,
    );
    win::reg_set(
        win::HKCU,
        &format!(
            "Software\\Classes\\WOW6432Node\\CLSID\\{}\\InprocServer32",
            clsid
        ),
        None,
        &dst32.to_string_lossy(),
    );
    win::reg_set(
        win::HKCU,
        &format!(
            "Software\\Classes\\WOW6432Node\\CLSID\\{}\\InprocServer32",
            clsid
        ),
        Some("ThreadingModel"),
        "Both",
    );
    win::reg_set(
        win::HKCU,
        &format!(
            "Software\\Classes\\CLSID\\{}\\Instance\\{}",
            cat, clsid
        ),
        Some("FriendlyName"),
        name,
    );
    win::reg_set(
        win::HKCU,
        &format!(
            "Software\\Classes\\WOW6432Node\\CLSID\\{}\\Instance\\{}",
            cat, clsid
        ),
        Some("FriendlyName"),
        name,
    );
    Ok(())
}

// ---------- удаление ----------

fn uninstall_run(target: &Path, silent: bool) -> Result<(), String> {
    if !silent {
        let r = win::msg_box(
            &format!(
                "Удалить Phone Cam полностью?\n\nБудут стёрты все созданные файлы (DLL, exe, страницы), запись о камере «{}» в реестре и автозапуск.",
                common::CAM_NAME
            ),
            "Phone Cam",
            win::MB_YESNO | win::MB_ICONWARNING,
        );
        if r != win::IDYES {
            std::process::exit(1);
        }
    }

    kill_running_under(target);

    // реестр: камера и автозапуск
    let clsid = common::CLSID;
    let cat = common::CATEGORY_VIDEO_IN;
    win::reg_delete_tree(win::HKCU, &format!("Software\\Classes\\CLSID\\{}", clsid));
    win::reg_delete_tree(
        win::HKCU,
        &format!("Software\\Classes\\WOW6432Node\\CLSID\\{}", clsid),
    );
    win::reg_delete_tree(
        win::HKCU,
        &format!("Software\\Classes\\CLSID\\{}\\Instance\\{}", cat, clsid),
    );
    win::reg_delete_tree(
        win::HKCU,
        &format!(
            "Software\\Classes\\WOW6432Node\\CLSID\\{}\\Instance\\{}",
            cat, clsid
        ),
    );
    win::reg_delete_value(
        win::HKCU,
        "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        common::RUN_VALUE_NAME,
    );

    // правило брандмауэра (без прав администратора просто пропустим)
    try_firewall("delete");

    // ярлыки
    let _ = fs::remove_file(desktop_dir().join("Phone Cam.lnk"));
    let _ = fs::remove_file(programs_dir().join("Phone Cam.lnk"));

    // файлы: всё, кроме самого себя — себя добьёт отложенная команда cmd
    let self_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    delete_dir_except(target, &self_exe);

    let cmd = format!(
        "ping -n 2 127.0.0.1 >nul & del /f /q \"{}\" & rmdir /s /q \"{}\"\n",
        self_exe.display(),
        target.to_string_lossy()
    );
    run_hidden("cmd.exe", &cmd);

    if !silent {
        win::msg_box(
            "Phone Cam удалён: файлы и DLL стёрты, камера убрана из реестра, автозапуск выключен.",
            "Phone Cam",
            win::MB_OK | win::MB_ICONINFORMATION,
        );
    }
    Ok(())
}

fn delete_dir_except(dir: &Path, except: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if paths_eq(&p, except) {
            continue;
        }
        if p.is_dir() {
            let _ = fs::remove_dir_all(&p);
        } else {
            let _ = fs::remove_file(&p);
        }
    }
}

// ---------- общее ----------

fn paths_eq(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn kill_running_under(target: &Path) {
    win::kill_processes_under(
        &[
            // имена exe-файлов (с расширением)
            "phone cam.exe",
            "phone cam server.exe",
        ],
        &target.to_string_lossy(),
    );
}

fn desktop_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Desktop"))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn programs_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(|p| {
            PathBuf::from(p)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

fn launch(exe: &Path, work_dir: &Path) {
    let _ = Command::new(exe).current_dir(work_dir).spawn();
}

fn run_hidden(file: &str, args: &str) {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    // команды передаём через stdin: cmd.exe исполняет их построчно,
    // экранирование командной строки не нужно (parity с raw-аргументами C#)
    if let Ok(mut child) = Command::new(file)
        .stdin(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(args.as_bytes());
        }
    }
}

fn try_firewall(action: &str) {
    use std::os::windows::process::CommandExt;
    let mut cmd = Command::new("netsh");
    cmd.args(["advfirewall", "firewall", action, "rule"]);
    cmd.arg(format!("name={}", common::RULE_NAME));
    if action == "add" {
        cmd.args([
            "dir=in",
            "action=allow",
            "protocol=TCP",
            "localport=8443,8444",
        ]);
    }
    let _ = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Ярлык через WScript.Shell (PowerShell, как и в C#-версии через COM).
fn make_shortcut(lnk: &Path, exe: &Path, work_dir: &Path, icon: &Path) {
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; $s.WorkingDirectory='{}'; $s.IconLocation='{},0'; $s.Save()",
        lnk.to_string_lossy().replace('\'', ""),
        exe.to_string_lossy().replace('\'', ""),
        work_dir.to_string_lossy().replace('\'', ""),
        icon.to_string_lossy().replace('\'', ""),
    );
    use std::os::windows::process::CommandExt;
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}