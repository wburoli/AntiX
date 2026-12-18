//! Native Win32 GDI BitBlt screen region capture and fast JPEG/base64 encoding.

use std::io::Cursor;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, RgbImage};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    SRCCOPY,
};

#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub image: RgbImage,
}

impl CapturedImage {
    pub fn width(&self) -> u32 {
        self.image.width()
    }

    pub fn height(&self) -> u32 {
        self.image.height()
    }
}

/// Capture a screen bounding box `(left, top, width, height)` via native Win32 GDI `BitBlt`.
pub fn capture_region(left: i32, top: i32, width: i32, height: i32) -> Option<CapturedImage> {
    let w = width.max(1);
    let h = height.max(1);
    unsafe {
        let hdc_screen = GetDC(std::ptr::null_mut());
        if hdc_screen.is_null() {
            return None;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_null() {
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return None;
        }
        let hbmp = CreateCompatibleBitmap(hdc_screen, w, h);
        if hbmp.is_null() {
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return None;
        }

        let old_bmp = SelectObject(hdc_mem, hbmp);
        let blt_ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, left, top, SRCCOPY | CAPTUREBLT);
        if blt_ok == 0 {
            // Retry without CAPTUREBLT in case a display driver rejects it
            let blt_retry = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, left, top, SRCCOPY);
            if blt_retry == 0 {
                SelectObject(hdc_mem, old_bmp);
                DeleteObject(hbmp);
                DeleteDC(hdc_mem);
                ReleaseDC(std::ptr::null_mut(), hdc_screen);
                return None;
            }
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            hdc_mem,
            hbmp,
            0,
            h as u32,
            bgra.as_mut_ptr() as *mut _,
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(hdc_mem, old_bmp);
        DeleteObject(hbmp);
        DeleteDC(hdc_mem);
        ReleaseDC(std::ptr::null_mut(), hdc_screen);

        if lines == 0 {
            return None;
        }

        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for px in bgra.chunks_exact(4) {
            rgb.push(px[2]); // R
            rgb.push(px[1]); // G
            rgb.push(px[0]); // B
        }

        RgbImage::from_raw(w as u32, h as u32, rgb).map(|image| CapturedImage { image })
    }
}

/// Downscale to `max_dim` (if larger) and JPEG-encode; returns `(base64, width, height, byte_len)`.
pub fn encode_image_for_vision(
    image: &RgbImage,
    max_dim: u32,
    quality: u8,
) -> Result<(String, u32, u32, usize), String> {
    let limit = max_dim.max(320);
    let q = quality.clamp(40, 95);
    let (w, h) = image.dimensions();

    let resized: RgbImage = if w.max(h) > limit {
        let dyn_img = DynamicImage::ImageRgb8(image.clone());
        dyn_img.resize(limit, limit, FilterType::Lanczos3).to_rgb8()
    } else {
        image.clone()
    };

    let (rw, rh) = resized.dimensions();
    let mut buf = Vec::new();
    {
        let mut cursor = Cursor::new(&mut buf);
        let mut encoder = JpegEncoder::new_with_quality(&mut cursor, q);
        encoder
            .encode(&resized, rw, rh, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("JPEG encode error: {e}"))?;
    }

    let nbytes = buf.len();
    let b64 = BASE64_STANDARD.encode(&buf);
    Ok((b64, rw, rh, nbytes))
}
