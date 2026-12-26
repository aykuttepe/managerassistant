//! Pencerenin ekran görüntüsünü PNG olarak alır. Görüntü yalnızca bellekte kalır, diske yazılmaz;
//! nereye gönderileceğine `providers::read_image` karar verir (yalnızca yerel model).

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic};

use crate::error::{AppError, AppResult};
use crate::observation::Rect;

/// PW_RENDERFULLCONTENT: DirectComposition ile çizilen pencereler (tarayıcı vb.) boş gelmez.
const RENDER_FULL: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
/// Bundan büyük pencerede model küçük yazıyı güvenilir okuyamıyor (ölçüm: 1600x900'e kadar iyi,
/// 1920x1040'ta bozuk).
const MAX_W: i32 = 1_620;
const MAX_H: i32 = 920;

fn plat(e: windows::core::Error) -> AppError {
    AppError::Platform(format!("ekran okunamadı: {}", e.message()))
}

/// 32 bit, yukarıdan aşağı bellek bitmap'i ve seçili olduğu DC; düşerken serbest bırakılır.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    len: usize,
}

impl Canvas {
    fn new(w: i32, h: i32) -> AppResult<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: info ve bits çağrı boyunca geçerli; hata yolunda DC serbest bırakılır.
        unsafe {
            let dc = CreateCompatibleDC(None);
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => Ok(Self {
                    dc,
                    bitmap,
                    old: SelectObject(dc, bitmap.into()),
                    bits,
                    len: w as usize * h as usize * 4,
                }),
                Ok(bitmap) => {
                    let _ = DeleteObject(bitmap.into());
                    let _ = DeleteDC(dc);
                    Err(AppError::Platform("ekran görüntüsü belleği alınamadı".into()))
                }
                Err(e) => {
                    let _ = DeleteDC(dc);
                    Err(plat(e))
                }
            }
        }
    }

    fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: bits, Canvas yaşadıkça geçerli olan len baytlık DIB belleğidir; GDI çizimi bitti.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits.cast::<u8>(), self.len)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: Tutamaklar bu yapıya ait ve bir kez serbest bırakılır.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// `masks` alanlarını (pencereye göre piksel) siyaha boyar.
fn black_out(pixels: &mut [u8], w: i32, h: i32, masks: &[Rect]) {
    for m in masks {
        let (x0, x1) = (m.left.clamp(0, w), m.right.clamp(0, w));
        for y in m.top.clamp(0, h)..m.bottom.clamp(0, h) {
            let row = (y * w) as usize * 4;
            if x0 < x1 {
                pixels[row + x0 as usize * 4..row + x1 as usize * 4].fill(0);
            }
        }
    }
}

/// BGRA görüntüyü gri tona çevirip tam sayı katıyla büyütür ve PNG olarak kodlar.
fn to_png(src: &[u8], w: usize, h: usize, k: usize) -> AppResult<Vec<u8>> {
    let mut gray = Vec::with_capacity(w * h * k * k);
    for y in 0..h {
        let mut line = Vec::with_capacity(w * k);
        for px in src[y * w * 4..(y + 1) * w * 4].as_chunks::<4>().0 {
            let v = (u32::from(px[0]) * 29 + u32::from(px[1]) * 150 + u32::from(px[2]) * 77) >> 8;
            line.extend(std::iter::repeat_n(v as u8, k));
        }
        for _ in 0..k {
            gray.extend_from_slice(&line);
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, (w * k) as u32, (h * k) as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut writer| writer.write_image_data(&gray))
        .map_err(|e| AppError::Platform(format!("ekran görüntüsü kodlanamadı: {e}")))?;
    Ok(out)
}

/// Pencerenin görüntüsünü iki ölçekte (1x, 2x) alır; iki okuma birbirini denetler. `passwords`
/// (ekran koordinatı) önce karartılır. Başka pencerelerin arkasındaki pencere de okunur;
/// küçültülmüş pencere okunamaz.
pub fn capture(hwnd: HWND, passwords: &[Rect]) -> AppResult<[Vec<u8>; 2]> {
    let mut r = RECT::default();
    // SAFETY: Salt okunur pencere sorguları.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return Err(AppError::Platform("pencere küçültülmüş, görüntüsü okunamaz".into()));
        }
        GetWindowRect(hwnd, &mut r).map_err(plat)?;
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w < 1 || h < 1 {
        return Err(AppError::Platform("pencerenin görünür alanı yok".into()));
    }
    if w > MAX_W || h > MAX_H {
        return Err(AppError::Platform(
            "pencere görüntüden güvenilir okunamayacak kadar büyük; kullanıcı küçültmeli".into(),
        ));
    }
    let mut canvas = Canvas::new(w, h)?;
    // SAFETY: Hedef DC bize ait ve pencere boyutunda.
    if !unsafe { PrintWindow(hwnd, canvas.dc, RENDER_FULL) }.as_bool() {
        return Err(AppError::Platform("pencere görüntüsü alınamadı".into()));
    }
    let masks: Vec<Rect> = passwords
        .iter()
        .map(|p| Rect {
            left: p.left - r.left,
            top: p.top - r.top,
            right: p.right - r.left,
            bottom: p.bottom - r.top,
        })
        .collect();
    let pixels = canvas.pixels();
    black_out(pixels, w, h, &masks);
    let png = |k| to_png(pixels, w as usize, h as usize, k);
    Ok([png(1)?, png(2)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_area_is_blacked_out_and_clamped() {
        let mut px = vec![9u8; 4 * 3 * 4];
        let m = Rect { left: 2, top: 1, right: 99, bottom: 2 };
        black_out(&mut px, 4, 3, &[m, Rect { left: -5, top: -5, right: 0, bottom: 0 }]);
        let at = |x: usize, y: usize| px[(y * 4 + x) * 4];
        assert_eq!((at(1, 1), at(2, 1), at(3, 1), at(2, 0), at(2, 2)), (9, 0, 0, 9, 9));
    }

    #[test]
    fn png_is_enlarged_grayscale() {
        let out = to_png(&[255, 255, 255, 0, 0, 0, 0, 0], 2, 1, 2).unwrap();
        let mut r = png::Decoder::new(std::io::Cursor::new(out)).read_info().unwrap();
        let mut buf = vec![0; 8];
        let info = r.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (4, 2));
        assert_eq!(buf, [255, 255, 0, 0, 255, 255, 0, 0]);
    }
}
