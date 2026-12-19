// Заглушка «камера не подключена»: серый кадр с надписями (порт make_placeholder).
use image::{ImageBuffer, Rgb, RgbImage};
use imageproc::drawing::draw_text_mut;
use ab_glyph::Font as _;

const LINES: [(&str, u32, [u8; 3], u32); 3] = [
    ("Камера не подключена", 46, [240, 243, 247], 66),
    ("Включи Phone Cam на компьютере", 28, [172, 180, 192], 44),
    (
        "и нажми «Запустить камеру» в мобильном приложении",
        26,
        [172, 180, 192],
        42,
    ),
];

fn load_font() -> Option<ab_glyph::FontArc> {
    let fonts_dir = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    for name in ["segoeui.ttf", "arial.ttf", "tahoma.ttf"] {
        let p = fonts_dir.join(name);
        if p.exists() {
            if let Ok(data) = std::fs::read(&p) {
                if let Ok(font) = ab_glyph::FontArc::try_from_vec(data) {
                    return Some(font);
                }
            }
        }
    }
    None
}

fn text_width(font: &ab_glyph::FontArc, text: &str, size: u32) -> f32 {
    let scale = ab_glyph::PxScale::from(size as f32);
    let mut w = 0f32;
    for c in text.chars() {
        w += font.h_advance_unscaled(font.glyph_id(c)) * scale.x;
    }
    w
}

/// Возвращает (RGB-буфер, JPEG) заглушки размера w x h.
pub fn make(w: u32, h: u32) -> (Vec<u8>, Vec<u8>) {
    let (w, h) = (w as u32, h as u32);
    let mut img: RgbImage = ImageBuffer::from_pixel(w, h, Rgb([64, 68, 76]));

    let font = load_font();
    if let Some(font) = font {
        let total_h: u32 = LINES.iter().map(|l| l.3).sum();
        let mut y = (h.saturating_sub(total_h)) / 2;
        for (text, size, color, line_h) in LINES.iter() {
            let tw = text_width(&font, text, *size);
            let x = ((w as f32 - tw) / 2.0).max(0.0) as i32;
            draw_text_mut(
                &mut img,
                Rgb(*color),
                x,
                (y + (line_h - size) / 2) as i32,
                ab_glyph::PxScale::from(*size as f32),
                &font,
                text,
            );
            y += line_h;
        }
    }

    let rgb = img.into_raw();
    let mut jpeg = Vec::new();
    {
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90);
        let _ = enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8);
    }
    (rgb, jpeg)
}