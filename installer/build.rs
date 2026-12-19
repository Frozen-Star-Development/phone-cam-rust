// Встраивание иконки в exe: свой .rc + windres/ar напрямую.
// winres не подходит: он передаёт windres "-I<каталог>", а путь репозитория
// содержит пробел ("AI Projects") — cc1 windres разбивает такой аргумент и падает.
// Поэтому .rc пишем сами, путь к .ico — абсолютный в кавычках, без -I.
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let out_dir = std::env::var("OUT_DIR").unwrap();

    // payload: каталог с файлами для встраивания (PC_PAYLOAD); по умолчанию ../payload
    let payload = std::env::var("PC_PAYLOAD").unwrap_or_else(|_| "../payload".to_string());
    let payload_abs = if Path::new(&payload).is_absolute() {
        PathBuf::from(&payload)
    } else {
        Path::new(&manifest).join(&payload)
    };
    println!("cargo:rustc-env=PAYLOAD_DIR={}", payload_abs.to_string_lossy());
    println!("cargo:rerun-if-env-changed=PC_PAYLOAD");

    let ico = Path::new(&manifest).join("phonecam.ico");
    println!("cargo:rerun-if-changed=phonecam.ico");
    if !ico.exists() {
        println!("cargo:warning=phonecam.ico не найден — exe без иконки");
        return;
    }

    // ico-путь для .rc: двойные обратные слеши
    let ico_rc = ico.to_string_lossy().replace('\\', "\\\\");
    let name = std::env::var("CARGO_PKG_NAME").unwrap_or_else(|_| "PhoneCam".into());
    let rc = format!(
        "#pragma code_page(65001)\n\
         1 VERSIONINFO\n\
         FILETYPE 0x1\n\
         FILEOS 0x40004\n\
         FILEVERSION 1, 0, 0, 0\n\
         PRODUCTVERSION 1, 0, 0, 0\n\
         FILESUBTYPE 0x0\n\
         FILEFLAGSMASK 0x3f\n\
         FILEFLAGS 0x0\n\
         {{\n\
         BLOCK \"StringFileInfo\"\n\
         {{\n\
         BLOCK \"000004b0\"\n\
         {{\n\
         VALUE \"ProductVersion\", \"1.0.0\"\n\
         VALUE \"FileVersion\", \"1.0.0\"\n\
         VALUE \"ProductName\", \"{name}\"\n\
         VALUE \"FileDescription\", \"{name}\"\n\
         }}\n\
         }}\n\
         BLOCK \"VarFileInfo\" {{\n\
         VALUE \"Translation\", 0x0, 0x04b0\n\
         }}\n\
         }}\n\
         1 ICON \"{ico_rc}\"\n",
        name = name,
        ico_rc = ico_rc
    );
    let rc_path = PathBuf::from(&out_dir).join("resource.rc");
    if let Err(e) = std::fs::write(&rc_path, rc) {
        println!("cargo:warning=не записал resource.rc: {}", e);
        return;
    }

    let obj = PathBuf::from(&out_dir).join("resource.o");
    let wr = Command::new("windres").arg(&rc_path).arg(&obj).status();
    match wr {
        Ok(s) if s.success() => {}
        _ => {
            println!("cargo:warning=windres не собрал иконку (нужен MinGW в PATH)");
            return;
        }
    }

    let lib = PathBuf::from(&out_dir).join("libresource.a");
    let ar = Command::new("ar").arg("rsc").arg(&lib).arg(&obj).status();
    match ar {
        Ok(s) if s.success() => {}
        _ => {
            println!("cargo:warning=ar не собрал libresource.a");
            return;
        }
    }

    println!("cargo:rustc-link-search=native={}", out_dir);
    println!("cargo:rustc-link-lib=static=resource");
}
