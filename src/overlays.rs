//! Native Win32 capture-protected overlays:
//! - Backgroundless per-pixel alpha TrueType StealthReplyHUD (UpdateLayeredWindow + fontdue)
//! - Fullscreen multi-monitor AreaSelectorOverlay and TargetPickerOverlay
//! - Quiet stacking corner ToastNotification windows

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

use fontdue::{Font, FontSettings};
use windows_sys::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, KillTimer, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, GWLP_USERDATA, IDC_CROSS, LWA_ALPHA, MSG, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

use crate::win32_utils::{
    apply_capture_protection, get_primary_screen_size, get_virtual_screen_bounds,
    move_layered_window, set_clipboard_text, set_window_click_through, to_wide,
    update_layered_rgba,
};

#[derive(Debug, Clone)]
pub enum OverlayEvent {
    AreaSelected(Option<(i32, i32, i32, i32)>),
    TargetPicked(Option<(i32, i32)>),
    HudMoved(i32, i32),
    HudAutoWrite(String),
    HudToggleLock,
}

#[derive(Debug, Clone)]
pub enum HudCommand {
    Show {
        text: String,
        opacity: f32,
        auto_hide_sec: i32,
        x: i32,
        y: i32,
        show_actions: bool,
        click_through: bool,
        capture_protection: bool,
        font_name: String,
        font_size: i32,
        ink_name: String,
        shadow: bool,
    },
    SetStyle {
        opacity: Option<f32>,
        font_name: Option<String>,
        font_size: Option<i32>,
        ink_name: Option<String>,
        shadow: Option<bool>,
    },
    SetClickThrough(bool),
    SetProtection(bool),
    Hide,
    Shutdown,
}

const WM_HUD_CMD: u32 = WM_USER + 41;
const WM_TOAST_CMD: u32 = WM_USER + 42;
const TIMER_HUD_HIDE: usize = 101;
const TIMER_HUD_COPIED_RESET: usize = 102;
const TIMER_TOAST_CLOSE: usize = 201;

fn ink_rgba(name: &str) -> [u8; 4] {
    match name {
        "White" => [246, 246, 250, 255],
        "Muted" => [161, 161, 172, 238],
        "Dark" => [24, 24, 28, 248],
        _ => [218, 218, 226, 248], // Silver
    }
}

fn resolve_font_path(font_name: &str) -> Option<PathBuf> {
    let win_dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
    let win_fonts = PathBuf::from(&win_dir).join("Fonts");
    let local_fonts = std::env::var("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("Microsoft").join("Windows").join("Fonts"))
        .ok();

    let primary_files: &[&str] = match font_name {
        "Roboto Medium" => &["Roboto-Medium.ttf", "seguisb.ttf", "arial.ttf"],
        "Roboto Regular" => &["Roboto-Regular.ttf", "segoeui.ttf", "arial.ttf"],
        "Bahnschrift" => &["bahnschrift.ttf", "seguisb.ttf", "arial.ttf"],
        "Segoe UI Semibold" => &["seguisb.ttf", "segoeui.ttf", "arial.ttf"],
        "Consolas" => &["consola.ttf", "seguisb.ttf", "arial.ttf"],
        _ => &["seguisb.ttf", "segoeui.ttf", "arial.ttf"],
    };

    for file in primary_files {
        let p = win_fonts.join(file);
        if p.exists() {
            return Some(p);
        }
        if let Some(ref lf) = local_fonts {
            let p2 = lf.join(file);
            if p2.exists() {
                return Some(p2);
            }
        }
    }
    None
}

fn load_font_cached(cache: &mut HashMap<String, Arc<Font>>, font_name: &str) -> Option<Arc<Font>> {
    if let Some(f) = cache.get(font_name) {
        return Some(f.clone());
    }
    let path = resolve_font_path(font_name)?;
    let bytes = std::fs::read(&path).ok()?;
    let font = Font::from_bytes(bytes, FontSettings::default()).ok()?;
    let arc = Arc::new(font);
    cache.insert(font_name.to_string(), arc.clone());
    Some(arc)
}

fn measure_text_width(font: &Font, text: &str, px: f32) -> f32 {
    let mut w = 0.0f32;
    for ch in text.chars() {
        let (metrics, _) = font.rasterize(ch, px);
        w += metrics.advance_width;
    }
    w
}

pub fn wrap_text_lines(font: &Font, text: &str, px: f32, max_width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for raw_para in normalized.split('\n') {
        if raw_para.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        let words: Vec<&str> = raw_para.split(' ').collect();
        let mut cur = String::new();
        for word in &words {
            let candidate = if cur.is_empty() {
                (*word).to_string()
            } else {
                format!("{cur} {word}")
            };
            if measure_text_width(font, &candidate, px) <= max_width {
                cur = candidate;
                continue;
            }
            if !cur.is_empty() {
                lines.push(cur);
            }
            if measure_text_width(font, word, px) <= max_width {
                cur = (*word).to_string();
            } else {
                let mut chunk = String::new();
                for ch in word.chars() {
                    let mut next = chunk.clone();
                    next.push(ch);
                    if measure_text_width(font, &next, px) <= max_width {
                        chunk = next;
                    } else {
                        if !chunk.is_empty() {
                            lines.push(chunk);
                        }
                        chunk = ch.to_string();
                    }
                }
                cur = chunk;
            }
        }
        if !cur.is_empty() || words.is_empty() {
            lines.push(cur);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn draw_text_onto_rgba(
    canvas: &mut [u8],
    cw: i32,
    ch: i32,
    font: &Font,
    text: &str,
    px: f32,
    x: i32,
    baseline_y: i32,
    rgba: [u8; 4],
) {
    let mut pen_x = x as f32;
    for ch_char in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch_char, px);
        let gx0 = pen_x.round() as i32 + metrics.xmin;
        let gy0 = baseline_y - metrics.height as i32 - metrics.ymin;

        for row in 0..metrics.height {
            let py = gy0 + row as i32;
            if py < 0 || py >= ch {
                continue;
            }
            for col in 0..metrics.width {
                let px_x = gx0 + col as i32;
                if px_x < 0 || px_x >= cw {
                    continue;
                }
                let cov = bitmap[row * metrics.width + col];
                if cov == 0 {
                    continue;
                }
                let src_a = ((cov as f32 / 255.0) * (rgba[3] as f32 / 255.0)).clamp(0.0, 1.0);
                let idx = ((py * cw + px_x) * 4) as usize;
                let dst_r = canvas[idx] as f32 / 255.0;
                let dst_g = canvas[idx + 1] as f32 / 255.0;
                let dst_b = canvas[idx + 2] as f32 / 255.0;
                let dst_a = canvas[idx + 3] as f32 / 255.0;

                let out_a = src_a + dst_a * (1.0 - src_a);
                if out_a > 0.0001 {
                    let s_r = rgba[0] as f32 / 255.0;
                    let s_g = rgba[1] as f32 / 255.0;
                    let s_b = rgba[2] as f32 / 255.0;
                    let out_r = (s_r * src_a + dst_r * dst_a * (1.0 - src_a)) / out_a;
                    let out_g = (s_g * src_a + dst_g * dst_a * (1.0 - src_a)) / out_a;
                    let out_b = (s_b * src_a + dst_b * dst_a * (1.0 - src_a)) / out_a;
                    canvas[idx] = (out_r * 255.0).round().clamp(0.0, 255.0) as u8;
                    canvas[idx + 1] = (out_g * 255.0).round().clamp(0.0, 255.0) as u8;
                    canvas[idx + 2] = (out_b * 255.0).round().clamp(0.0, 255.0) as u8;
                    canvas[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        pen_x += metrics.advance_width;
    }
}

#[derive(Clone, Copy)]
enum HudActionId {
    Copy,
    Type,
    Pass,
    Close,
}

struct ActionBox {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    id: HudActionId,
}

struct HudState {
    hwnd: isize,
    visible: bool,
    text: String,
    base_opacity: f32,
    auto_hide_sec: i32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    show_actions: bool,
    click_through: bool,
    capture_protection: bool,
    font_name: String,
    font_size: i32,
    ink_name: String,
    shadow: bool,
    hovered: bool,
    copied_flash: bool,
    drag_active: bool,
    drag_start_cursor: POINT,
    drag_start_win: (i32, i32),
    moved_during_drag: bool,
    action_boxes: Vec<ActionBox>,
    font_cache: HashMap<String, Arc<Font>>,
    cmd_rx: mpsc::Receiver<HudCommand>,
    evt_tx: Sender<OverlayEvent>,
}

impl HudState {
    fn current_alpha(&self) -> f32 {
        if self.hovered {
            (self.base_opacity + 0.36).max(0.65).min(0.98)
        } else {
            self.base_opacity
        }
    }

    fn hide(&mut self) {
        if self.hwnd != 0 {
            unsafe {
                KillTimer(self.hwnd as HWND, TIMER_HUD_HIDE);
                KillTimer(self.hwnd as HWND, TIMER_HUD_COPIED_RESET);
                ShowWindow(self.hwnd as HWND, SW_HIDE);
            }
        }
        self.visible = false;
        self.hovered = false;
        self.copied_flash = false;
        self.drag_active = false;
    }

    fn arm_auto_hide(&self) {
        if self.hwnd == 0 {
            return;
        }
        unsafe {
            KillTimer(self.hwnd as HWND, TIMER_HUD_HIDE);
            if self.auto_hide_sec > 0 && !self.hovered {
                SetTimer(
                    self.hwnd as HWND,
                    TIMER_HUD_HIDE,
                    (self.auto_hide_sec as u32) * 1000,
                    None,
                );
            }
        }
    }

    fn render(&mut self) {
        if self.hwnd == 0 || !self.visible {
            return;
        }
        let font = load_font_cached(&mut self.font_cache, &self.font_name)
            .or_else(|| load_font_cached(&mut self.font_cache, "Segoe UI Semibold"));
        let Some(font) = font else {
            return;
        };

        let px = (self.font_size.clamp(10, 24) as f32) * 1.25;
        let act_px = ((self.font_size - 3).max(10) as f32) * 1.2;
        let max_text_w = 460.0f32;
        let lines = wrap_text_lines(&font, &self.text, px, max_text_w);

        let line_metrics = font.horizontal_line_metrics(px);
        let (ascent, line_h) = if let Some(lm) = line_metrics {
            let asc = lm.ascent.ceil() as i32;
            let lh = (lm.new_line_size.ceil() as i32).max(self.font_size + 5);
            (asc, lh)
        } else {
            ((px * 0.85) as i32, self.font_size + 6)
        };

        let mut max_line_w = 1i32;
        for line in &lines {
            if !line.is_empty() {
                let lw = measure_text_width(&font, line, px).ceil() as i32;
                if lw > max_line_w {
                    max_line_w = lw;
                }
            }
        }

        let pad_x = 8i32;
        let pad_y = 6i32;
        let show_bar = self.hovered && self.show_actions;
        let bar_h = if show_bar {
            (self.font_size + 2).max(14) + 6
        } else {
            0
        };

        let min_bar_w = if show_bar { 210 } else { 40 };
        let img_w = min_bar_w.max(max_line_w + pad_x * 2);
        let (vx, vy, vw, vh) = get_virtual_screen_bounds();
        let max_h = (vh - 40).max(120);
        let raw_h = (lines.len() as i32) * line_h + pad_y * 2 + bar_h;
        let img_h = raw_h.max(24).min(max_h);

        self.x = self.x.clamp(vx, vx + vw - img_w.min(160));
        self.y = self.y.clamp(vy, vy + vh - img_h.min(80));
        self.w = img_w;
        self.h = img_h;

        let bg_alpha = if self.click_through { 0u8 } else { 1u8 };
        let mut canvas = vec![0u8; (img_w as usize) * (img_h as usize) * 4];
        if bg_alpha > 0 {
            for px_chunk in canvas.chunks_exact_mut(4) {
                px_chunk[3] = bg_alpha;
            }
        }

        let fg = ink_rgba(&self.ink_name);
        let shadow_rgba = if self.ink_name == "Dark" {
            [244, 244, 248, 150]
        } else {
            [8, 8, 12, 175]
        };

        let mut y_cursor = pad_y;
        for line in &lines {
            if y_cursor + line_h > img_h - bar_h - 2 {
                break;
            }
            let baseline = y_cursor + ascent;
            if !line.is_empty() {
                if self.shadow {
                    draw_text_onto_rgba(
                        &mut canvas,
                        img_w,
                        img_h,
                        &font,
                        line,
                        px,
                        pad_x + 1,
                        baseline + 1,
                        shadow_rgba,
                    );
                    draw_text_onto_rgba(
                        &mut canvas,
                        img_w,
                        img_h,
                        &font,
                        line,
                        px,
                        pad_x,
                        baseline + 1,
                        shadow_rgba,
                    );
                }
                draw_text_onto_rgba(
                    &mut canvas, img_w, img_h, &font, line, px, pad_x, baseline, fg,
                );
            }
            y_cursor += line_h;
        }

        self.action_boxes.clear();
        if show_bar {
            let bar_y = y_cursor + 2;
            let bar_baseline = bar_y + (act_px * 0.85) as i32;
            let copy_lbl = if self.copied_flash { "copied" } else { "copy" };
            let pass_lbl = if self.click_through { "locked" } else { "pass" };
            let actions = [
                (HudActionId::Copy, copy_lbl),
                (HudActionId::Type, "type"),
                (HudActionId::Pass, pass_lbl),
                (HudActionId::Close, "close"),
            ];
            let act_fg = if self.ink_name == "Dark" {
                [24, 24, 28, 225]
            } else {
                [190, 190, 202, 230]
            };
            let sep_fg = [92, 92, 104, 190];
            let mut ax = pad_x;
            for (idx, (act_id, lbl)) in actions.iter().enumerate() {
                if idx > 0 {
                    draw_text_onto_rgba(
                        &mut canvas,
                        img_w,
                        img_h,
                        &font,
                        "·",
                        act_px,
                        ax,
                        bar_baseline,
                        sep_fg,
                    );
                    ax += measure_text_width(&font, "· ", act_px).round() as i32;
                }
                let w_lbl = (measure_text_width(&font, lbl, act_px).round() as i32).max(24);
                if self.shadow {
                    draw_text_onto_rgba(
                        &mut canvas,
                        img_w,
                        img_h,
                        &font,
                        lbl,
                        act_px,
                        ax + 1,
                        bar_baseline + 1,
                        shadow_rgba,
                    );
                }
                draw_text_onto_rgba(
                    &mut canvas,
                    img_w,
                    img_h,
                    &font,
                    lbl,
                    act_px,
                    ax,
                    bar_baseline,
                    act_fg,
                );
                self.action_boxes.push(ActionBox {
                    x0: ax - 3,
                    y0: bar_y - 2,
                    x1: ax + w_lbl + 4,
                    y1: bar_y + bar_h,
                    id: *act_id,
                });
                ax += w_lbl + 8;
            }
        }

        // Apply capture protection BEFORE showing window so no unmasked frame ever appears
        apply_capture_protection(self.hwnd, self.capture_protection);
        set_window_click_through(self.hwnd, self.click_through);
        update_layered_rgba(
            self.hwnd,
            img_w,
            img_h,
            &canvas,
            self.x,
            self.y,
            self.current_alpha(),
        );
        unsafe {
            ShowWindow(self.hwnd as HWND, SW_SHOWNOACTIVATE);
        }
        apply_capture_protection(self.hwnd, self.capture_protection);
        set_window_click_through(self.hwnd, self.click_through);
    }

    fn handle_cmd(&mut self, cmd: HudCommand) -> bool {
        match cmd {
            HudCommand::Show {
                text,
                opacity,
                auto_hide_sec,
                x,
                y,
                show_actions,
                click_through,
                capture_protection,
                font_name,
                font_size,
                ink_name,
                shadow,
            } => {
                self.text = text;
                self.base_opacity = opacity.clamp(0.04, 0.95);
                self.auto_hide_sec = auto_hide_sec.max(0);
                self.x = x;
                self.y = y;
                self.show_actions = show_actions;
                self.click_through = click_through;
                self.capture_protection = capture_protection;
                self.font_name = font_name;
                self.font_size = font_size.clamp(10, 24);
                self.ink_name = ink_name;
                self.shadow = shadow;
                self.copied_flash = false;
                self.visible = true;
                self.render();
                self.arm_auto_hide();
            }
            HudCommand::SetStyle {
                opacity,
                font_name,
                font_size,
                ink_name,
                shadow,
            } => {
                if let Some(op) = opacity {
                    self.base_opacity = op.clamp(0.04, 0.95);
                }
                if let Some(fn_name) = font_name {
                    self.font_name = fn_name;
                }
                if let Some(sz) = font_size {
                    self.font_size = sz.clamp(10, 24);
                }
                if let Some(ink) = ink_name {
                    self.ink_name = ink;
                }
                if let Some(sh) = shadow {
                    self.shadow = sh;
                }
                if self.visible {
                    self.render();
                }
            }
            HudCommand::SetClickThrough(ct) => {
                self.click_through = ct;
                if self.visible {
                    self.render();
                }
            }
            HudCommand::SetProtection(prot) => {
                self.capture_protection = prot;
                apply_capture_protection(self.hwnd, prot);
            }
            HudCommand::Hide => {
                self.hide();
            }
            HudCommand::Shutdown => {
                self.hide();
                if self.hwnd != 0 {
                    unsafe {
                        DestroyWindow(self.hwnd as HWND);
                    }
                }
                return false;
            }
        }
        true
    }
}

pub struct StealthHudHandle {
    hwnd: isize,
    tx: Sender<HudCommand>,
}

impl StealthHudHandle {
    pub fn spawn(evt_tx: Sender<OverlayEvent>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<HudCommand>();
        let (hwnd_tx, hwnd_rx) = mpsc::channel::<isize>();

        thread::Builder::new()
            .name("antix-hud".into())
            .spawn(move || unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());
                let class_name = to_wide("AntiXStealthHudWnd");
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(hud_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: LoadCursorW(std::ptr::null_mut(), 32512 as _), // IDC_ARROW
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                RegisterClassW(&wc);

                let state = Box::new(HudState {
                    hwnd: 0,
                    visible: false,
                    text: String::new(),
                    base_opacity: 0.22,
                    auto_hide_sec: 8,
                    x: 40,
                    y: 40,
                    w: 120,
                    h: 36,
                    show_actions: true,
                    click_through: false,
                    capture_protection: true,
                    font_name: "Roboto Medium".to_string(),
                    font_size: 14,
                    ink_name: "Silver".to_string(),
                    shadow: true,
                    hovered: false,
                    copied_flash: false,
                    drag_active: false,
                    drag_start_cursor: POINT { x: 0, y: 0 },
                    drag_start_win: (40, 40),
                    moved_during_drag: false,
                    action_boxes: Vec::new(),
                    font_cache: HashMap::new(),
                    cmd_rx,
                    evt_tx,
                });
                let state_ptr = Box::into_raw(state);

                let title = to_wide("");
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    40,
                    40,
                    120,
                    36,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    hinst,
                    state_ptr as *const _,
                );

                if !hwnd.is_null() {
                    (*state_ptr).hwnd = hwnd as isize;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
                    apply_capture_protection(hwnd as isize, true);
                }
                let _ = hwnd_tx.send(hwnd as isize);

                if hwnd.is_null() {
                    drop(Box::from_raw(state_ptr));
                    return;
                }

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = Box::from_raw(state_ptr);
            })
            .ok();

        let hwnd = hwnd_rx.recv().unwrap_or(0);
        Self { hwnd, tx: cmd_tx }
    }

    pub fn send(&self, cmd: HudCommand) {
        let _ = self.tx.send(cmd);
        if self.hwnd != 0 {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_HUD_CMD, 0, 0);
            }
        }
    }
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HudState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *state_ptr;

    match msg {
        WM_HUD_CMD => {
            while let Ok(cmd) = state.cmd_rx.try_recv() {
                if !state.handle_cmd(cmd) {
                    return 0;
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if state.drag_active {
                let mut cur = POINT { x: 0, y: 0 };
                GetCursorPos(&mut cur);
                let dx = cur.x - state.drag_start_cursor.x;
                let dy = cur.y - state.drag_start_cursor.y;
                if dx.abs() > 2 || dy.abs() > 2 {
                    state.moved_during_drag = true;
                }
                let (vx, vy, vw, vh) = get_virtual_screen_bounds();
                let nx = (state.drag_start_win.0 + dx).clamp(vx, vx + vw - 80);
                let ny = (state.drag_start_win.1 + dy).clamp(vy, vy + vh - 40);
                state.x = nx;
                state.y = ny;
                move_layered_window(state.hwnd, nx, ny, state.current_alpha());
            } else if !state.hovered {
                state.hovered = true;
                KillTimer(hwnd, TIMER_HUD_HIDE);
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                state.render();
            }
            0
        }
        WM_MOUSELEAVE_MSG => {
            if !state.drag_active && state.hovered {
                state.hovered = false;
                state.copied_flash = false;
                state.render();
                state.arm_auto_hide();
            }
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as i32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as i32;

            if state.hovered && state.show_actions {
                let mut clicked_action = None;
                for ab in &state.action_boxes {
                    if lx >= ab.x0 && lx <= ab.x1 && ly >= ab.y0 && ly <= ab.y1 {
                        clicked_action = Some(ab.id);
                        break;
                    }
                }
                if let Some(act) = clicked_action {
                    match act {
                        HudActionId::Copy => {
                            let txt = state.text.clone();
                            set_clipboard_text(&txt);
                            state.copied_flash = true;
                            state.render();
                            SetTimer(hwnd, TIMER_HUD_COPIED_RESET, 1200, None);
                        }
                        HudActionId::Type => {
                            let txt = state.text.clone();
                            state.hide();
                            let _ = state.evt_tx.send(OverlayEvent::HudAutoWrite(txt));
                        }
                        HudActionId::Pass => {
                            let _ = state.evt_tx.send(OverlayEvent::HudToggleLock);
                        }
                        HudActionId::Close => {
                            state.hide();
                        }
                    }
                    return 0;
                }
            }

            state.drag_active = true;
            state.moved_during_drag = false;
            GetCursorPos(&mut state.drag_start_cursor);
            state.drag_start_win = (state.x, state.y);
            SetCapture(hwnd);
            0
        }
        WM_LBUTTONUP => {
            if state.drag_active {
                state.drag_active = false;
                ReleaseCapture();
                if state.moved_during_drag {
                    let _ = state.evt_tx.send(OverlayEvent::HudMoved(state.x, state.y));
                }
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let txt = state.text.clone();
            set_clipboard_text(&txt);
            state.hide();
            0
        }
        WM_RBUTTONUP => {
            state.hide();
            0
        }
        WM_TIMER => {
            if wparam == TIMER_HUD_HIDE {
                state.hide();
            } else if wparam == TIMER_HUD_COPIED_RESET {
                KillTimer(hwnd, TIMER_HUD_COPIED_RESET);
                if state.copied_flash {
                    state.copied_flash = false;
                    if state.visible {
                        state.render();
                    }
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

// ---------------------------------------------------------------------------
// Fullscreen AreaSelectorOverlay & TargetPickerOverlay
// ---------------------------------------------------------------------------

struct SelectorState {
    is_target_picker: bool,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    dragging: bool,
    start_x: i32,
    start_y: i32,
    cur_x: i32,
    cur_y: i32,
    closed: bool,
    evt_tx: Sender<OverlayEvent>,
}

pub fn spawn_area_selector(capture_protection: bool, evt_tx: Sender<OverlayEvent>) {
    spawn_selector_window(false, capture_protection, evt_tx);
}

pub fn spawn_target_picker(capture_protection: bool, evt_tx: Sender<OverlayEvent>) {
    spawn_selector_window(true, capture_protection, evt_tx);
}

fn spawn_selector_window(
    is_target_picker: bool,
    capture_protection: bool,
    evt_tx: Sender<OverlayEvent>,
) {
    thread::Builder::new()
        .name("antix-overlay".into())
        .spawn(move || unsafe {
            let (vx, vy, vw, vh) = get_virtual_screen_bounds();
            let hinst = GetModuleHandleW(std::ptr::null());
            let class_name = to_wide("AntiXSelectorOverlayWnd");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(selector_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_CROSS),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let state = Box::new(SelectorState {
                is_target_picker,
                vx,
                vy,
                vw,
                vh,
                dragging: false,
                start_x: 0,
                start_y: 0,
                cur_x: 0,
                cur_y: 0,
                closed: false,
                evt_tx,
            });
            let state_ptr = Box::into_raw(state);

            let title = to_wide("");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                state_ptr as *const _,
            );

            if hwnd.is_null() {
                let s = Box::from_raw(state_ptr);
                if s.is_target_picker {
                    let _ = s.evt_tx.send(OverlayEvent::TargetPicked(None));
                } else {
                    let _ = s.evt_tx.send(OverlayEvent::AreaSelected(None));
                }
                return;
            }

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let alpha: u8 = if is_target_picker { 56 } else { 62 };
            SetLayeredWindowAttributes(hwnd, 0 as COLORREF, alpha, LWA_ALPHA);
            apply_capture_protection(hwnd as isize, capture_protection);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            apply_capture_protection(hwnd as isize, capture_protection);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let _ = Box::from_raw(state_ptr);
        })
        .ok();
}

unsafe extern "system" fn selector_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SelectorState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *state_ptr;

    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);

            let mem_dc = CreateCompatibleDC(hdc);
            let mem_bmp = CreateCompatibleBitmap(hdc, state.vw, state.vh);
            let old_bmp = SelectObject(mem_dc, mem_bmp);

            let bg_brush = CreateSolidBrush(0x00000000);
            let full_rc = RECT {
                left: 0,
                top: 0,
                right: state.vw,
                bottom: state.vh,
            };
            FillRect(mem_dc, &full_rc, bg_brush);
            DeleteObject(bg_brush);

            // Top instruction banner
            let banner_half_w = if state.is_target_picker { 180 } else { 195 };
            let banner_rc = RECT {
                left: state.vw / 2 - banner_half_w,
                top: 16,
                right: state.vw / 2 + banner_half_w,
                bottom: 48,
            };
            let b_fill = CreateSolidBrush(0x00141111); // BGR #111114
            FillRect(mem_dc, &banner_rc, b_fill);
            DeleteObject(b_fill);
            let b_border = CreateSolidBrush(0x00322A2A); // BGR #2A2A32
            FrameRect(mem_dc, &banner_rc, b_border);
            DeleteObject(b_border);

            let font_name = to_wide("Segoe UI");
            let hfont = CreateFontW(
                -13,
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                1,
                0,
                0,
                0,
                0,
                font_name.as_ptr(),
            );
            let old_font = SelectObject(mem_dc, hfont);
            SetBkMode(mem_dc, TRANSPARENT as i32);
            SetTextColor(mem_dc, 0x00D8D4D4); // BGR #D4D4D8

            let prompt_txt = if state.is_target_picker {
                "CLICK TARGET INPUT  ·  ESC TO CANCEL"
            } else {
                "DRAG REGION  ·  ESC OR RIGHT-CLICK TO CANCEL"
            };
            let mut txt_w = to_wide(prompt_txt);
            let mut b_text_rc = banner_rc;
            DrawTextW(
                mem_dc,
                txt_w.as_mut_ptr(),
                -1,
                &mut b_text_rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );

            if !state.is_target_picker && state.dragging {
                let x0 = state.start_x.min(state.cur_x) - state.vx;
                let y0 = state.start_y.min(state.cur_y) - state.vy;
                let x1 = state.start_x.max(state.cur_x) - state.vx;
                let y1 = state.start_y.max(state.cur_y) - state.vy;
                let w = (x1 - x0).max(0);
                let h = (y1 - y0).max(0);

                let sel_rc = RECT {
                    left: x0,
                    top: y0,
                    right: x1,
                    bottom: y1,
                };
                let sel_fill = CreateSolidBrush(0x007A7171); // BGR #71717A
                FillRect(mem_dc, &sel_rc, sel_fill);
                DeleteObject(sel_fill);

                let pen = CreatePen(PS_SOLID as i32, 2, 0x00D8D4D4);
                let old_pen = SelectObject(mem_dc, pen);
                let sel_border = CreateSolidBrush(0x00AAA1A1);
                FrameRect(mem_dc, &sel_rc, sel_border);
                DeleteObject(sel_border);
                SelectObject(mem_dc, old_pen);
                DeleteObject(pen);

                let dim_str = format!("{w} × {h}");
                let mut dim_w = to_wide(&dim_str);
                let label_y = if y0 > 24 { y0 - 20 } else { y0 + 6 };
                let mut dim_rc = RECT {
                    left: x0 + 6,
                    top: label_y,
                    right: x0 + 220,
                    bottom: label_y + 20,
                };
                SetTextColor(mem_dc, 0x00E7E4E4);
                DrawTextW(
                    mem_dc,
                    dim_w.as_mut_ptr(),
                    -1,
                    &mut dim_rc,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            SelectObject(mem_dc, old_font);
            DeleteObject(hfont);

            BitBlt(hdc, 0, 0, state.vw, state.vh, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old_bmp);
            DeleteObject(mem_bmp);
            DeleteDC(mem_dc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_LBUTTONDOWN => {
            if !state.is_target_picker {
                let mut cur = POINT { x: 0, y: 0 };
                GetCursorPos(&mut cur);
                state.dragging = true;
                state.start_x = cur.x;
                state.start_y = cur.y;
                state.cur_x = cur.x;
                state.cur_y = cur.y;
                SetCapture(hwnd);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            if !state.is_target_picker && state.dragging {
                let mut cur = POINT { x: 0, y: 0 };
                GetCursorPos(&mut cur);
                state.cur_x = cur.x;
                state.cur_y = cur.y;
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if state.closed {
                return 0;
            }
            let mut cur = POINT { x: 0, y: 0 };
            GetCursorPos(&mut cur);
            if state.is_target_picker {
                state.closed = true;
                DestroyWindow(hwnd);
                let _ = state.evt_tx.send(OverlayEvent::TargetPicked(Some((cur.x, cur.y))));
            } else {
                ReleaseCapture();
                state.closed = true;
                let left = state.start_x.min(cur.x);
                let top = state.start_y.min(cur.y);
                let width = (cur.x - state.start_x).abs();
                let height = (cur.y - state.start_y).abs();
                let res = if state.dragging && width > 12 && height > 12 {
                    Some((left, top, width, height))
                } else {
                    None
                };
                DestroyWindow(hwnd);
                let _ = state.evt_tx.send(OverlayEvent::AreaSelected(res));
            }
            0
        }
        WM_RBUTTONUP => {
            if !state.closed {
                state.closed = true;
                ReleaseCapture();
                DestroyWindow(hwnd);
                if state.is_target_picker {
                    let _ = state.evt_tx.send(OverlayEvent::TargetPicked(None));
                } else {
                    let _ = state.evt_tx.send(OverlayEvent::AreaSelected(None));
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE as usize && !state.closed {
                state.closed = true;
                ReleaseCapture();
                DestroyWindow(hwnd);
                if state.is_target_picker {
                    let _ = state.evt_tx.send(OverlayEvent::TargetPicked(None));
                } else {
                    let _ = state.evt_tx.send(OverlayEvent::AreaSelected(None));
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

// ---------------------------------------------------------------------------
// Stacking Corner Toast Notifications
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum ToastCommand {
    Show {
        text: String,
        quiet: bool,
        capture_protection: bool,
    },
    SetProtection(bool),
    CloseAll,
    Shutdown,
}

struct ToastItem {
    hwnd: isize,
    w: i32,
    h: i32,
    text: String,
    quiet: bool,
}

struct ToastManagerState {
    ctrl_hwnd: isize,
    capture_protection: bool,
    items: Vec<ToastItem>,
    cmd_rx: mpsc::Receiver<ToastCommand>,
}

pub struct ToastManagerHandle {
    ctrl_hwnd: isize,
    tx: Sender<ToastCommand>,
}

impl ToastManagerHandle {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<ToastCommand>();
        let (hwnd_tx, hwnd_rx) = mpsc::channel::<isize>();

        thread::Builder::new()
            .name("antix-toasts".into())
            .spawn(move || unsafe {
                let hinst = GetModuleHandleW(std::ptr::null());

                let ctrl_cls = to_wide("AntiXToastCtrlWnd");
                let wc_ctrl = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(toast_ctrl_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: ctrl_cls.as_ptr(),
                };
                RegisterClassW(&wc_ctrl);

                let toast_cls = to_wide("AntiXToastItemWnd");
                let wc_toast = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(toast_item_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: toast_cls.as_ptr(),
                };
                RegisterClassW(&wc_toast);

                let state = Box::new(ToastManagerState {
                    ctrl_hwnd: 0,
                    capture_protection: true,
                    items: Vec::new(),
                    cmd_rx,
                });
                let state_ptr = Box::into_raw(state);

                let empty = to_wide("");
                let ctrl_hwnd = CreateWindowExW(
                    0,
                    ctrl_cls.as_ptr(),
                    empty.as_ptr(),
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
                if !ctrl_hwnd.is_null() {
                    (*state_ptr).ctrl_hwnd = ctrl_hwnd as isize;
                    SetWindowLongPtrW(ctrl_hwnd, GWLP_USERDATA, state_ptr as isize);
                }
                let _ = hwnd_tx.send(ctrl_hwnd as isize);
                if ctrl_hwnd.is_null() {
                    drop(Box::from_raw(state_ptr));
                    return;
                }

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = Box::from_raw(state_ptr);
            })
            .ok();

        let ctrl_hwnd = hwnd_rx.recv().unwrap_or(0);
        Self {
            ctrl_hwnd,
            tx: cmd_tx,
        }
    }

    pub fn send(&self, cmd: ToastCommand) {
        let _ = self.tx.send(cmd);
        if self.ctrl_hwnd != 0 {
            unsafe {
                PostMessageW(self.ctrl_hwnd as HWND, WM_TOAST_CMD, 0, 0);
            }
        }
    }
}

unsafe fn reposition_toasts(items: &[ToastItem]) {
    let (sw, sh) = get_primary_screen_size();
    let mut y = sh - 48;
    for item in items.iter().rev() {
        let x = sw - item.w - 14;
        y -= item.h;
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
            item.hwnd as HWND,
            windows_sys::Win32::UI::WindowsAndMessaging::HWND_TOPMOST,
            x,
            y,
            item.w,
            item.h,
            windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );
        y -= 5;
    }
}

unsafe extern "system" fn toast_ctrl_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastManagerState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *state_ptr;

    if msg == WM_TOAST_CMD {
        while let Ok(cmd) = state.cmd_rx.try_recv() {
            match cmd {
                ToastCommand::Show {
                    text,
                    quiet,
                    capture_protection,
                } => {
                    state.capture_protection = capture_protection;
                    let char_count = text.chars().count().max(6) as i32;
                    let w = (char_count * 7 + 28).clamp(110, 340);
                    let h = if quiet { 26 } else { 30 };

                    let hinst = GetModuleHandleW(std::ptr::null());
                    let cls = to_wide("AntiXToastItemWnd");
                    let empty = to_wide("");
                    let thwnd = CreateWindowExW(
                        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                        cls.as_ptr(),
                        empty.as_ptr(),
                        WS_POPUP,
                        0,
                        0,
                        w,
                        h,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        hinst,
                        std::ptr::null(),
                    );
                    if !thwnd.is_null() {
                        let item_box = Box::new((state_ptr, text.clone(), quiet, w, h));
                        let item_ptr = Box::into_raw(item_box);
                        SetWindowLongPtrW(thwnd, GWLP_USERDATA, item_ptr as isize);

                        let alpha: u8 = if quiet { 72 } else { 184 };
                        SetLayeredWindowAttributes(thwnd, 0, alpha, LWA_ALPHA);
                        apply_capture_protection(thwnd as isize, capture_protection);

                        state.items.push(ToastItem {
                            hwnd: thwnd as isize,
                            w,
                            h,
                            text,
                            quiet,
                        });
                        while state.items.len() > 5 {
                            let old = state.items.remove(0);
                            DestroyWindow(old.hwnd as HWND);
                        }
                        reposition_toasts(&state.items);
                        ShowWindow(thwnd, SW_SHOWNOACTIVATE);
                        apply_capture_protection(thwnd as isize, capture_protection);
                        let dur = if quiet { 1400 } else { 2200 };
                        SetTimer(thwnd, TIMER_TOAST_CLOSE, dur, None);
                    }
                }
                ToastCommand::SetProtection(prot) => {
                    state.capture_protection = prot;
                    for item in &state.items {
                        apply_capture_protection(item.hwnd, prot);
                    }
                }
                ToastCommand::CloseAll => {
                    for item in state.items.drain(..) {
                        DestroyWindow(item.hwnd as HWND);
                    }
                }
                ToastCommand::Shutdown => {
                    for item in state.items.drain(..) {
                        DestroyWindow(item.hwnd as HWND);
                    }
                    DestroyWindow(hwnd);
                    PostQuitMessage(0);
                    return 0;
                }
            }
        }
        return 0;
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn toast_item_proc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let data_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        as *mut (*mut ToastManagerState, String, bool, i32, i32);

    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !data_ptr.is_null() {
                let (_, ref text, quiet, w, h) = *data_ptr;
                let bg = CreateSolidBrush(if quiet { 0x000F0C0C } else { 0x00181414 });
                let rc = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                FillRect(hdc, &rc, bg);
                DeleteObject(bg);

                let border = CreateSolidBrush(if quiet { 0x00221B1B } else { 0x00342A2A });
                FrameRect(hdc, &rc, border);
                DeleteObject(border);

                let bar = CreateSolidBrush(0x00463F3F);
                let bar_rc = RECT {
                    left: 1,
                    top: 1,
                    right: if quiet { 3 } else { 4 },
                    bottom: h - 1,
                };
                FillRect(hdc, &bar_rc, bar);
                DeleteObject(bar);

                let font_name = to_wide("Segoe UI");
                let hfont = CreateFontW(
                    if quiet { -11 } else { -12 },
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    0,
                    0,
                    font_name.as_ptr(),
                );
                let old_f = SelectObject(hdc, hfont);
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, if quiet { 0x00AAA1A1 } else { 0x00E7E4E4 });
                let mut trc = RECT {
                    left: 10,
                    top: 0,
                    right: w - 8,
                    bottom: h,
                };
                let mut tw = to_wide(text);
                DrawTextW(
                    hdc,
                    tw.as_mut_ptr(),
                    -1,
                    &mut trc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(hdc, old_f);
                DeleteObject(hfont);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TOAST_CLOSE {
                KillTimer(hwnd, TIMER_TOAST_CLOSE);
                if !data_ptr.is_null() {
                    let (mgr_ptr, _, _, _, _) = *data_ptr;
                    if !mgr_ptr.is_null() {
                        let mgr = &mut *mgr_ptr;
                        mgr.items.retain(|i| i.hwnd != hwnd as isize);
                        reposition_toasts(&mgr.items);
                    }
                }
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            if !data_ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(data_ptr));
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// Keep unused fields read cleanly
#[allow(dead_code)]
fn _keep_toast_fields(t: &ToastItem) -> (&str, bool) {
    (&t.text, t.quiet)
}
