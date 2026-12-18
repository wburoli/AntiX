#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api_client;
mod app;
mod autowrite;
mod capture;
mod config;
mod constants;
mod hotkeys;
mod overlays;
mod widgets;
mod win32_utils;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use app::{pick_runtime_title, AntiXApp};
use config::ConfigStore;
use win32_utils::{
    apply_capture_protection, init_windows_environment, load_embedded_egui_icon, to_wide,
    SingleInstanceMutex,
};

fn run_smoke_check() -> Result<(), String> {
    // 1. Validate config loading and sanitization
    let tmp_dir = std::env::temp_dir().join(format!("antix_smoke_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let cfg_path = tmp_dir.join("smoke_config.json");
    let store = ConfigStore::new(Some(cfg_path.clone()));
    let snap = store.snapshot();
    if snap.provider.is_empty() || snap.max_tokens < 200 || snap.autowrite.min_wpm < 60 {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err("Config sanitization invariant failed".to_string());
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 2. Validate prompt formatting
    let req = api_client::build_provider_request(
        "dGVzdA==",
        "deepseek",
        "sk-smoke",
        "Solve 2+2",
        "thinking",
        "deepseek-flash",
        800,
    );
    let text_part = req.payload["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    if !text_part.starts_with(constants::EMBEDDED_IDENTITY_PROMPT)
        || !text_part.ends_with("Solve 2+2")
    {
        return Err("Prompt formatting check failed".to_string());
    }

    // 3. Validate <think> stripping
    let stripped = api_client::strip_think_tags("<think>internal\nreasoning</think>\n  Final Answer ");
    if stripped != "Final Answer" {
        return Err(format!("<think> stripping failed: got '{stripped}'"));
    }

    // 4. Validate AutoWrite WPM plan generation
    let eta = autowrite::estimate_eta_seconds("Hello world!\nNext line.", 120, 260, true, true);
    let plan = autowrite::build_typing_schedule("Hello!", 120, 260, true, true);
    if eta == 0 || plan.len() != 6 {
        return Err("AutoWrite WPM plan generation failed".to_string());
    }

    // 5. Validate capture exclusion helper on a temporary hidden HWND
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW, WS_POPUP,
        };
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls = to_wide("AntiXSmokeTestWnd");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(DefWindowProcW),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        let empty = to_wide("");
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            empty.as_ptr(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err("Failed to create dummy HWND for capture exclusion check".to_string());
        }
        let ok_on = apply_capture_protection(hwnd as isize, true);
        let ok_off = apply_capture_protection(hwnd as isize, false);
        DestroyWindow(hwnd);
        if !ok_on || !ok_off {
            return Err("SetWindowDisplayAffinity capture exclusion helper failed".to_string());
        }
    }

    Ok(())
}

fn main() {
    if std::env::args().any(|a| a == "--smoke") {
        init_windows_environment();
        match run_smoke_check() {
            Ok(()) => {
                println!("AntiX --smoke OK");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("AntiX --smoke FAILED: {e}");
                std::process::exit(1);
            }
        }
    }

    init_windows_environment();

    let (mut mutex, already_running) = SingleInstanceMutex::acquire();
    if already_running {
        mutex.release();
        return;
    }

    let store = ConfigStore::new(None);
    let cfg = store.snapshot();
    let runtime_title = pick_runtime_title(&cfg.stealth.window_title);

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([468.0, 495.0])
        .with_min_inner_size([440.0, 460.0])
        .with_resizable(false)
        .with_always_on_top()
        .with_title(runtime_title);

    if let Some(icon) = load_embedded_egui_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let _ = eframe::run_native(
        "AntiX",
        options,
        Box::new(move |cc| Ok(Box::new(AntiXApp::new(cc, store, mutex)))),
    );
}
