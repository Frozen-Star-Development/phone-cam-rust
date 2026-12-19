# PhoneCam-rust — переписывание Phone Cam на Rust

Полноценный порт приложения с C#/Python на Rust: сервер, лончер и установщик
с полным поведением оригинала (те же имена exe, порты, settings.json, протокол
QR/статуса, трей, автозапуск, брандмауэр, регистрация виртуальной камеры OBS).

## Структура workspace

| крайт            | что это                                                          |
|------------------|------------------------------------------------------------------|
| `common`         | общие константы, settings.json, Win32-хелперы, локализация (10 языков) |
| `server`         | HTTP/HTTPS-сервер: `/status`, `/qr.png`, `/phone`, `/preview`, виртуальная камера |
| `launcher`       | окно + трей (egui/eframe), запуск/остановка сервера, регистрация камеры |
| `installer`      | установщик/деинсталлятор с встроенным payload                    |

## Сборка

Требования в PATH: `cargo` (stable-x86_64-pc-windows-gnu) и MinGW (`gcc`,
`windres`, `ar`). Иконки встраиваются собственным build.rs через windres+ar
(winres не подходит: путь репозитория содержит пробел).

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

Результат:

- `dist\` — готовая папка приложения: `Phone Cam.exe`, `Phone Cam server.exe`,
  `phone.html`, `preview.html`, `phonecam.ico`, `README.md`, `dll\…`;
- `PhoneCamSetup.exe` — установщик (копия себя кладётся в `Uninstall.exe`).

## Режимы запуска

- `Phone Cam.exe` — обычный запуск;
- `Phone Cam.exe /autostart` — старт свёрнутым в трей (значение в автозапуске);
- `Phone Cam.exe /uninstall` — удаление записи камеры, автозапуска и папки;
- `Phone Cam.exe /demo-overlay` — показ индикатора занятости (проверка UI);
- `PhoneCamSetup.exe /silent` — установка без диалогов;
- `PhoneCamSetup.exe /target:папка` — установка в другую папку (для проверок);
- `Uninstall.exe /uninstall` — полное удаление.

## Замечания для разработки

- `assets\` — копии общих файлов (`phone.html`, `preview.html`, `phonecam.ico`,
  `README.md`, `dll\obs-virtualcam-module*.dll`). Источник — репозиторий
  `Frozen-Star-Development/phone-cam`; при обновлении копий синхронизировать.
- `common/src/loc.rs` — **генерируемый** файл (10 языков × 55 ключей).
  Генератор: скрипт из `Loc.cs`; править нужно генератор, не файл.
- Настройки живут в `%LOCALAPPDATA%\PhoneCam\settings.json` — тот же файл,
  что и у C#-версии (паритет).
- Сервер слушает 8444 (HTTP) и 8443 (HTTPS, самоподписанный сертификат);
  журнал — `server.log` рядом с exe.
- Лончер держит сервер в Job Object с `KILL_ON_JOB_CLOSE`: сервер не выживает
  после жёсткого выхода лончера.