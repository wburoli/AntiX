//! Windows Win32 utilities: single-instance mutex, DWM chrome, capture guard,
//! clipboard, DPI awareness, layered window updates, and System Tray icon.

use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::OnceLock;
use std::thread;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, ERROR_ALREADY_EXISTS, HWND, POINT, RECT, SIZE,
};
use windows_sys::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetSystemMetrics, GetWindowLongW, IsIconic, LoadIconW, LoadImageW, LookupIconIdFromDirectoryEx,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowLongW, SetWindowPos, SetWindowTextW, ShowWindow,
    TrackPopupMenu, TranslateMessage, UpdateLayeredWindow, GWL_EXSTYLE, HICON, HWND_TOPMOST,
    IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LR_DEFAULTSIZE, LR_LOADFROMFILE, LWA_ALPHA,
    MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, TPM_LEFTALIGN, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WDA_NONE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_USER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

use crate::constants::APP_MUTEX_NAME;

const CF_UNICODETEXT_ID: u32 = 13;
const EMBEDDED_ICO: &[u8] = include_bytes!("../assets/antix_glossy.ico");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleShowHide,
    HideAll,
    ToggleClickThrough,
    Panic,
    Quit,
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn init_windows_environment() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub struct SingleInstanceMutex {
    handle: isize,
}

impl SingleInstanceMutex {
    pub fn acquire() -> (Self, bool) {
        let wide = to_wide(APP_MUTEX_NAME);
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            let already = GetLastError() == ERROR_ALREADY_EXISTS;
            (Self { handle: handle as isize }, already)
        }
    }

    pub fn release(&mut self) {
        if self.handle != 0 {
            unsafe {
                CloseHandle(self.handle as _);
            }
            self.handle = 0;
        }
    }
}

impl Drop for SingleInstanceMutex {
    fn drop(&mut self) {
        self.release();
    }
}

pub fn apply_capture_protection(hwnd: isize, enabled: bool) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        if !enabled {
            return SetWindowDisplayAffinity(hwnd as HWND, WDA_NONE) != 0;
        }
        if SetWindowDisplayAffinity(hwnd as HWND, WDA_EXCLUDEFROMCAPTURE) != 0 {
            return true;
        }
        SetWindowDisplayAffinity(hwnd as HWND, WDA_MONITOR) != 0
    }
}

pub fn apply_dark_titlebar(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let val: i32 = 1;
        let hr = DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &val as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        if hr != 0 {
            let _ = DwmSetWindowAttribute(
                hwnd as HWND,
                19,
                &val as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
        }
        let corner = DWMWCP_ROUND as i32;
        let _ = DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &corner as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn set_window_opacity(hwnd: isize, opacity: f32) {
    if hwnd == 0 {
        return;
    }
    let clamped = opacity.clamp(0.35, 1.0);
    let alpha = (clamped * 255.0).round() as u8;
    unsafe {
        let style = GetWindowLongW(hwnd as HWND, GWL_EXSTYLE);
        if (style & WS_EX_LAYERED as i32) == 0 {
            SetWindowLongW(hwnd as HWND, GWL_EXSTYLE, style | WS_EX_LAYERED as i32);
        }
        SetLayeredWindowAttributes(hwnd as HWND, 0 as COLORREF, alpha, LWA_ALPHA);
    }
}

pub fn set_window_click_through(hwnd: isize, enabled: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let style = GetWindowLongW(hwnd as HWND, GWL_EXSTYLE);
        let new_style = if enabled {
            style | WS_EX_LAYERED as i32 | WS_EX_TRANSPARENT as i32
        } else {
            (style | WS_EX_LAYERED as i32) & !(WS_EX_TRANSPARENT as i32)
        };
        if new_style != style {
            SetWindowLongW(hwnd as HWND, GWL_EXSTYLE, new_style);
            SetWindowPos(
                hwnd as HWND,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

pub fn set_window_title(hwnd: isize, title: &str) {
    if hwnd == 0 {
        return;
    }
    let wide = to_wide(title);
    unsafe {
        SetWindowTextW(hwnd as HWND, wide.as_ptr());
    }
}

pub fn set_window_topmost(hwnd: isize, topmost: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let insert_after = if topmost { HWND_TOPMOST } else { std::ptr::null_mut() };
        SetWindowPos(
            hwnd as HWND,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn show_window(hwnd: isize, activate: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        if IsIconic(hwnd as HWND) != 0 {
            ShowWindow(hwnd as HWND, SW_RESTORE);
        } else {
            ShowWindow(hwnd as HWND, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
        }
        if activate {
            SetForegroundWindow(hwnd as HWND);
        }
    }
}

pub fn hide_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        ShowWindow(hwnd as HWND, SW_HIDE);
    }
}

pub fn is_window_minimized(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { IsIconic(hwnd as HWND) != 0 }
}

pub fn get_foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

pub fn get_virtual_screen_bounds() -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        (vx, vy, vw, vh)
    }
}

pub fn get_primary_screen_size() -> (i32, i32) {
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        (sw, sh)
    }
}

pub fn open_folder_in_explorer(folder: &Path) {
    let op = to_wide("open");
    let path_w = to_wide(&folder.to_string_lossy());
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOW as i32,
        );
    }
}

/// Render premultiplied BGRA bytes directly onto a layered HWND via `UpdateLayeredWindow`.
pub fn update_layered_rgba(
    hwnd: isize,
    width: i32,
    height: i32,
    rgba_straight: &[u8],
    x: i32,
    y: i32,
    global_opacity: f32,
) -> bool {
    if hwnd == 0 || width <= 0 || height <= 0 || rgba_straight.len() < (width * height * 4) as usize {
        return false;
    }
    unsafe {
        let style = GetWindowLongW(hwnd as HWND, GWL_EXSTYLE);
        if (style & WS_EX_LAYERED as i32) == 0 {
            SetWindowLongW(hwnd as HWND, GWL_EXSTYLE, style | WS_EX_LAYERED as i32);
        }

        // Convert straight RGBA -> premultiplied BGRA
        let pixel_count = (width * height) as usize;
        let mut bgra = vec![0u8; pixel_count * 4];
        for i in 0..pixel_count {
            let src = i * 4;
            let r = rgba_straight[src] as u16;
            let g = rgba_straight[src + 1] as u16;
            let b = rgba_straight[src + 2] as u16;
            let a = rgba_straight[src + 3] as u16;
            bgra[src] = ((b * a + 127) / 255) as u8;
            bgra[src + 1] = ((g * a + 127) / 255) as u8;
            bgra[src + 2] = ((r * a + 127) / 255) as u8;
            bgra[src + 3] = a as u8;
        }

        let hdc_screen = GetDC(std::ptr::null_mut());
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if hbmp.is_null() || bits.is_null() {
            if !hbmp.is_null() {
                DeleteObject(hbmp);
            }
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);
            return false;
        }

        let old_bmp = SelectObject(hdc_mem, hbmp);
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());

        let mut pt_dst = POINT { x, y };
        let sz = SIZE { cx: width, cy: height };
        let pt_src = POINT { x: 0, y: 0 };
        let alpha_byte = (global_opacity * 255.0).round().clamp(8.0, 255.0) as u8;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha_byte,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let ok = UpdateLayeredWindow(
            hwnd as HWND,
            hdc_screen,
            &mut pt_dst,
            &sz,
            hdc_mem,
            &pt_src,
            0,
            &blend,
            ULW_ALPHA,
        );

        SelectObject(hdc_mem, old_bmp);
        DeleteObject(hbmp);
        DeleteDC(hdc_mem);
        ReleaseDC(std::ptr::null_mut(), hdc_screen);
        ok != 0
    }
}

pub fn move_layered_window(hwnd: isize, x: i32, y: i32, global_opacity: f32) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let mut pt_dst = POINT { x, y };
        let alpha_byte = (global_opacity * 255.0).round().clamp(8.0, 255.0) as u8;
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha_byte,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd as HWND,
            std::ptr::null_mut(),
            &mut pt_dst,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
            &blend,
            ULW_ALPHA,
        ) != 0
    }
}

pub fn set_clipboard_text(text: &str) -> bool {
    let wide = to_wide(text);
    let byte_len = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_UNICODETEXT_ID, hmem).is_null();
        CloseClipboard();
        ok
    }
}

pub fn get_clipboard_text() -> String {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return String::new();
        }
        let handle = GetClipboardData(CF_UNICODETEXT_ID);
        if handle.is_null() {
            CloseClipboard();
            return String::new();
        }
        let ptr = GlobalLock(handle as _) as *const u16;
        let mut out = String::new();
        if !ptr.is_null() {
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
                if len > 2_000_000 {
                    break;
                }
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            out = String::from_utf16_lossy(slice);
            GlobalUnlock(handle as _);
        }
        CloseClipboard();
        out
    }
}

pub fn load_embedded_egui_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(EMBEDDED_ICO).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

fn load_hicon_for_tray() -> HICON {
    unsafe {
        let offset = LookupIconIdFromDirectoryEx(
            EMBEDDED_ICO.as_ptr(),
            1,
            32,
            32,
            LR_DEFAULTCOLOR,
        );
        if offset > 0 && (offset as usize) < EMBEDDED_ICO.len() {
            let icon_data = &EMBEDDED_ICO[offset as usize..];
            let hicon = CreateIconFromResourceEx(
                icon_data.as_ptr(),
                icon_data.len() as u32,
                1,
                0x00030000,
                32,
                32,
                LR_DEFAULTCOLOR,
            );
            if !hicon.is_null() {
                return hicon;
            }
        }
        // Try disk assets/antix.ico fallback
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let p = dir.join("assets").join("antix.ico");
                if p.exists() {
                    let w = to_wide(&p.to_string_lossy());
                    let h = LoadImageW(
                        std::ptr::null_mut(),
                        w.as_ptr(),
                        IMAGE_ICON,
                        0,
                        0,
                        LR_LOADFROMFILE | LR_DEFAULTSIZE,
                    );
                    if !h.is_null() {
                        return h as HICON;
                    }
                }
            }
        }
        LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
    }
}

const WM_TRAY: u32 = WM_USER + 20;
const CMD_SHOW: u16 = 1001;
const CMD_HIDE_ALL: u16 = 1002;
const CMD_CLICKTHROUGH: u16 = 1003;
const CMD_PANIC: u16 = 1004;
const CMD_QUIT: u16 = 1005;

static TRAY_TX: OnceLock<Sender<TrayCommand>> = OnceLock::new();

pub struct TrayIcon {
    hwnd: isize,
}

impl TrayIcon {
    pub fn start(tooltip: &str, tx: Sender<TrayCommand>) -> Self {
        let _ = TRAY_TX.set(tx);
        let tip = tooltip.to_string();
        let (hwnd_tx, hwnd_rx) = std::sync::mpsc::channel::<isize>();

        thread::Builder::new()
            .name("antix-tray".into())
            .spawn(move || unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                let class_name = to_wide("AntiXTrayWndClass");
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(tray_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let tip_w = to_wide(&tip);
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    tip_w.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    std::ptr::null(),
                );
                let _ = hwnd_tx.send(hwnd as isize);
                if hwnd.is_null() {
                    return;
                }

                let hicon = load_hicon_for_tray();
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = 1;
                nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
                nid.uCallbackMessage = WM_TRAY;
                nid.hIcon = hicon;
                let tip_units: Vec<u16> = tip.encode_utf16().take(127).collect();
                for (i, &ch) in tip_units.iter().enumerate() {
                    nid.szTip[i] = ch;
                }
                Shell_NotifyIconW(NIM_ADD, &nid);

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                Shell_NotifyIconW(NIM_DELETE, &nid);
                if !hicon.is_null() {
                    DestroyIcon(hicon);
                }
            })
            .ok();

        let hwnd = hwnd_rx.recv().unwrap_or(0);
        Self { hwnd }
    }

    pub fn update_tooltip(&self, tooltip: &str) {
        if self.hwnd == 0 {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd as HWND;
            nid.uID = 1;
            nid.uFlags = NIF_TIP;
            let tip_units: Vec<u16> = tooltip.encode_utf16().take(127).collect();
            for (i, &ch) in tip_units.iter().enumerate() {
                nid.szTip[i] = ch;
            }
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn stop(&mut self) {
        if self.hwnd != 0 {
            unsafe {
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = self.hwnd as HWND;
                nid.uID = 1;
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
            }
            self.hwnd = 0;
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        WM_TRAY => {
            let event = lparam as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                if let Some(tx) = TRAY_TX.get() {
                    let _ = tx.send(TrayCommand::ToggleShowHide);
                }
            } else if event == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            }
            0
        }
        WM_COMMAND => {
            let cmd = (wparam & 0xFFFF) as u16;
            if let Some(tx) = TRAY_TX.get() {
                match cmd {
                    CMD_SHOW => {
                        let _ = tx.send(TrayCommand::ToggleShowHide);
                    }
                    CMD_HIDE_ALL => {
                        let _ = tx.send(TrayCommand::HideAll);
                    }
                    CMD_CLICKTHROUGH => {
                        let _ = tx.send(TrayCommand::ToggleClickThrough);
                    }
                    CMD_PANIC => {
                        let _ = tx.send(TrayCommand::Panic);
                    }
                    CMD_QUIT => {
                        let _ = tx.send(TrayCommand::Quit);
                    }
                    _ => {}
                }
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let s_show = to_wide("Show / Hide");
    let s_hide_all = to_wide("Hide All");
    let s_ct = to_wide("Toggle HUD Click-Through");
    let s_sep = to_wide("");
    let s_panic = to_wide("Panic (End Task)");
    let s_quit = to_wide("Quit");

    AppendMenuW(menu, MF_STRING, CMD_SHOW as usize, s_show.as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_HIDE_ALL as usize, s_hide_all.as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_CLICKTHROUGH as usize, s_ct.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, s_sep.as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_PANIC as usize, s_panic.as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_QUIT as usize, s_quit.as_ptr());

    let mut pos = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pos);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(menu, TPM_LEFTALIGN, pos.x, pos.y, 0, hwnd, std::ptr::null::<RECT>());
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
}
