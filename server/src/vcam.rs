// Виртуальная камера OBS: протокол разделяемой памяти «OBSVirtualCamVideo».
// Порт shared-memory-queue.c из pyvirtualcam (лицензия GPL-2.0):
// заголовок очереди + 3 слота NV12-кадров; читатель — DirectShow-фильтр OBS.
use std::os::raw::c_void;
use std::ptr;

const FILE_MAP_READ: u32 = 0x0002;
const FILE_MAP_ALL_ACCESS: u32 = 0x000F001F;
// PAGE_READWRITE = 0x04 (0x08 — это PAGE_WRITECOPY: из- него MapViewOfFile
// с FILE_MAP_ALL_ACCESS даёт отказ в доступе)
const PAGE_READWRITE: u32 = 0x04;
const KEY_READ: u32 = 0x00020019;
const ERROR_SUCCESS: i32 = 0;
const FRAME_HEADER_SIZE: usize = 32;

const VIDEO_NAME: &str = "OBSVirtualCamVideo";

// состояния очереди
const STATE_STARTING: u32 = 1;
const STATE_READY: u32 = 2;
const STATE_STOPPING: u32 = 3;

#[repr(C)]
struct QueueHeader {
    write_idx: u32,
    read_idx: u32,
    state: u32,
    offsets: [u32; 3],
    qtype: u32,
    cx: u32,
    cy: u32,
    _pad: u32, // выравнивание перед u64 (как в C)
    interval: u64,
    reserved: [u32; 8],
}

#[link(name = "kernel32")]
extern "C" {
    fn CreateFileMappingW(
        h_file: *mut c_void,
        sa: *mut c_void,
        prot: u32,
        max_high: u32,
        max_low: u32,
        name: *const u16,
    ) -> *mut c_void;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn MapViewOfFile(h: *mut c_void, access: u32, off_high: u32, off_low: u32, len: usize) -> *mut c_void;
    fn UnmapViewOfFile(addr: *const c_void) -> i32;
    fn CloseHandle(h: *mut c_void) -> i32;
    fn QueryPerformanceFrequency(freq: *mut i64) -> i32;
    fn QueryPerformanceCounter(cnt: *mut i64) -> i32;
}

#[link(name = "advapi32")]
extern "C" {
    fn RegOpenKeyExW(
        key: *mut c_void,
        sub_key: *const u16,
        opts: u32,
        access: u32,
        result: *mut *mut c_void,
    ) -> i32;
    fn RegCloseKey(key: *mut c_void) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn align32(mut size: usize) -> usize {
    size = (size + 31) & !31usize;
    size
}

fn clsid_registered() -> bool {
    // CLSID камеры должен быть зарегистрирован установщиком Phone Cam / OBS
    let hkey_classes_root = 0x8000_0000usize as *mut c_void;
    let path = wide(&format!("CLSID\\{}", common::CLSID));
    let mut key: *mut c_void = ptr::null_mut();
    unsafe {
        let r = RegOpenKeyExW(hkey_classes_root, path.as_ptr(), 0, KEY_READ, &mut key);
        if r == ERROR_SUCCESS && !key.is_null() {
            RegCloseKey(key);
            true
        } else {
            false
        }
    }
}

/// Писатель очереди: создаёт разделяемую память и пишет NV12-кадры.
pub struct VCam {
    handle: *mut c_void,
    header: *mut QueueHeader,
    w: u32,
    h: u32,
    nv12: Vec<u8>,
    clock_freq: i64,
    closed: bool,
}

unsafe impl Send for VCam {}

impl VCam {
    pub fn new(w: u32, h: u32, fps: f64) -> Result<VCam, String> {
        if !clsid_registered() {
            return Err(
                "OBS Virtual Camera device not found! Did you install OBS?".to_string(),
            );
        }

        let name = wide(VIDEO_NAME);
        // очередь уже существует: если старый писатель закрылся штатно
        // (STOPPING), ждём, пока читатели освободят секцию (фильтр OBS/Discord
        // перезакроет её сам); иначе канал реально занят (например, камерой OBS)
        unsafe {
            for _ in 0..15 {
                let existing = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
                if existing.is_null() {
                    break;
                }
                let qstate = {
                    let view = MapViewOfFile(existing, FILE_MAP_READ, 0, 0, 0);
                    let s = if !view.is_null() {
                        let s = ptr::read_volatile(&(*(view as *const QueueHeader)).state);
                        UnmapViewOfFile(view);
                        s
                    } else {
                        0
                    };
                    CloseHandle(existing);
                    s
                };
                if qstate != STATE_STOPPING {
                    return Err("virtual camera output could not be started".to_string());
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }

        // раскладка: заголовок + 3 слота (timestamp + NV12-кадр), каждый выровнен по 32
        let frame_size = (w as usize) * (h as usize) * 3 / 2;
        let mut size = align32(std::mem::size_of::<QueueHeader>());
        let mut offsets = [0u32; 3];
        for i in 0..3 {
            offsets[i] = size as u32;
            size = align32(size + frame_size + FRAME_HEADER_SIZE);
        }

        let interval = (10_000_000.0 / fps) as u64;

        unsafe {
            // INVALID_HANDLE_VALUE — как в эталоне pyvirtualcam (pagefile-backed)
            let handle = CreateFileMappingW(
                -1isize as *mut c_void,
                ptr::null_mut(),
                PAGE_READWRITE,
                0,
                size as u32,
                name.as_ptr(),
            );
            if handle.is_null() {
                return Err("virtual camera output could not be started".to_string());
            }
            let header = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if header.is_null() {
                CloseHandle(handle);
                return Err("virtual camera output could not be started".to_string());
            }

            let hq = header as *mut QueueHeader;
            ptr::write_volatile(&mut (*hq).write_idx, 0);
            ptr::write_volatile(&mut (*hq).read_idx, 0);
            ptr::write_volatile(&mut (*hq).state, STATE_STARTING);
            ptr::write_volatile(&mut (*hq).offsets, offsets);
            ptr::write_volatile(&mut (*hq).qtype, 0);
            ptr::write_volatile(&mut (*hq).cx, w);
            ptr::write_volatile(&mut (*hq).cy, h);
            ptr::write_volatile(&mut (*hq).interval, interval);
            for r in (*hq).reserved.iter_mut() {
                *r = 0;
            }

            let mut freq: i64 = 0;
            QueryPerformanceFrequency(&mut freq);

            Ok(VCam {
                handle,
                header: hq,
                w,
                h,
                nv12: vec![0u8; frame_size],
                clock_freq: if freq > 0 { freq } else { 1 },
                closed: false,
            })
        }
    }

    fn timestamp_ns(&self) -> u64 {
        unsafe {
            let mut cnt: i64 = 0;
            QueryPerformanceCounter(&mut cnt);
            let t = (cnt as f64) * 1_000_000_000.0 / (self.clock_freq as f64);
            t as u64
        }
    }

    /// Отправить RGB-кадр (w*h*3) в очередь как NV12.
    pub fn send_rgb(&mut self, rgb: &[u8]) -> Result<(), String> {
        if self.closed {
            return Err("camera closed".to_string());
        }
        rgb_to_nv12(rgb, self.w as usize, self.h as usize, &mut self.nv12);

        let w = self.w as usize;
        let h = self.h as usize;
        let y_bytes = w * h;
        let uv_bytes = w * h / 2;

        unsafe {
            let hq = self.header;
            let inc = ptr::read_volatile(&(*hq).write_idx).wrapping_add(1);
            ptr::write_volatile(&mut (*hq).write_idx, inc);
            let idx = (inc % 3) as usize;

            let slot = (hq as *mut u8).add((*hq).offsets[idx] as usize);
            let ts = slot as *mut u64;
            ptr::write_volatile(ts, self.timestamp_ns());
            let frame = slot.add(FRAME_HEADER_SIZE);
            ptr::copy_nonoverlapping(self.nv12.as_ptr(), frame, y_bytes);
            ptr::copy_nonoverlapping(
                self.nv12[y_bytes..].as_ptr(),
                frame.add(y_bytes),
                uv_bytes,
            );

            ptr::write_volatile(&mut (*hq).read_idx, inc);
            ptr::write_volatile(&mut (*hq).state, STATE_READY);
        }
        Ok(())
    }

    /// Счётчик отправленных кадров ведёт сервер (state.cam_frames_sent).
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        unsafe {
            if !self.header.is_null() {
                ptr::write_volatile(&mut (*self.header).state, STATE_STOPPING);
                UnmapViewOfFile(self.header as *const c_void);
            }
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
            self.header = ptr::null_mut();
            self.handle = ptr::null_mut();
        }
    }
}

impl Drop for VCam {
    fn drop(&mut self) {
        self.close();
    }
}

/// RGB (BT.601) -> NV12: планарный Y + чередующиеся U/V с усреднением 2x2.
fn rgb_to_nv12(rgb: &[u8], w: usize, h: usize, out: &mut Vec<u8>) {
    out.clear();
    out.resize(w * h + w * h / 2, 0);
    let y_plane = &mut out[..w * h];
    for y in 0..h {
        let row = &rgb[y * w * 3..(y + 1) * w * 3];
        let dst = &mut y_plane[y * w..(y + 1) * w];
        for x in 0..w {
            let r = row[x * 3] as i32;
            let g = row[x * 3 + 1] as i32;
            let b = row[x * 3 + 2] as i32;
            dst[x] = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
        }
    }
    let uv_plane = &mut out[w * h..];
    let hw = w / 2;
    for uy in 0..h / 2 {
        for ux in 0..hw {
            let mut sr = 0i32;
            let mut sg = 0i32;
            let mut sb = 0i32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let px = (ux * 2 + dx) * 3;
                    let py = (uy * 2 + dy) * w * 3 + px;
                    sr += rgb[py] as i32;
                    sg += rgb[py + 1] as i32;
                    sb += rgb[py + 2] as i32;
                }
            }
            let r = sr / 4;
            let g = sg / 4;
            let b = sb / 4;
            let u = ((-43 * r - 85 * g + 128 * b) >> 8) + 128;
            let v = ((128 * r - 106 * g - 22 * b) >> 8) + 128;
            uv_plane[uy * w + ux * 2] = u as u8;
            uv_plane[uy * w + ux * 2 + 1] = v as u8;
        }
    }
}