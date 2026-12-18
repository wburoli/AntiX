//! Global hotkey normalization, modifier-combo parsing, and GetAsyncKeyState polling.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::config::KeybindsConfig;
use crate::win32_utils::get_foreground_hwnd;

const MOD_ORDER: [&str; 4] = ["ctrl", "alt", "shift", "win"];

pub fn canonical_modifier(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "ctrl_l" | "ctrl_r" | "control" => Some("ctrl"),
        "alt" | "alt_l" | "alt_r" | "alt_gr" | "menu" => Some("alt"),
        "shift" | "shift_l" | "shift_r" => Some("shift"),
        "win" | "cmd" | "cmd_l" | "cmd_r" | "super" | "lwin" | "rwin" => Some("win"),
        _ => None,
    }
}

pub fn is_modifier_name(name: &str) -> bool {
    MOD_ORDER.contains(&name)
}

pub fn vk_to_key_name(vk: i32) -> Option<String> {
    match vk {
        0x11 | 0xA2 | 0xA3 => Some("ctrl".into()),
        0x12 | 0xA4 | 0xA5 => Some("alt".into()),
        0x10 | 0xA0 | 0xA1 => Some("shift".into()),
        0x5B | 0x5C => Some("win".into()),
        0x08 => Some("backspace".into()),
        0x09 => Some("tab".into()),
        0x0D => Some("enter".into()),
        0x13 => Some("pause".into()),
        0x14 => Some("caps_lock".into()),
        0x1B => Some("esc".into()),
        0x20 => Some("space".into()),
        0x21 => Some("page_up".into()),
        0x22 => Some("page_down".into()),
        0x23 => Some("end".into()),
        0x24 => Some("home".into()),
        0x25 => Some("left".into()),
        0x26 => Some("up".into()),
        0x27 => Some("right".into()),
        0x28 => Some("down".into()),
        0x2C => Some("print_screen".into()),
        0x2D => Some("insert".into()),
        0x2E => Some("delete".into()),
        0x30..=0x39 => Some(((vk as u8) as char).to_string()),
        0x41..=0x5A => Some(((vk as u8) as char).to_ascii_lowercase().to_string()),
        0x60..=0x69 => Some(format!("num{}", vk - 0x60)),
        0x70..=0x87 => Some(format!("f{}", vk - 0x6F)),
        0xBA => Some(";".into()),
        0xBB => Some("=".into()),
        0xBC => Some(",".into()),
        0xBD => Some("-".into()),
        0xBE => Some(".".into()),
        0xBF => Some("/".into()),
        0xC0 => Some("`".into()),
        0xDB => Some("[".into()),
        0xDC => Some("\\".into()),
        0xDD => Some("]".into()),
        0xDE => Some("'".into()),
        _ => None,
    }
}

pub fn key_name_to_vk(name: &str) -> Option<i32> {
    let n = name.trim().to_ascii_lowercase();
    match n.as_str() {
        "backspace" => Some(0x08),
        "tab" => Some(0x09),
        "enter" | "return" => Some(0x0D),
        "pause" => Some(0x13),
        "caps_lock" => Some(0x14),
        "esc" | "escape" => Some(0x1B),
        "space" => Some(0x20),
        "page_up" => Some(0x21),
        "page_down" => Some(0x22),
        "end" => Some(0x23),
        "home" => Some(0x24),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "print_screen" => Some(0x2C),
        "insert" | "ins" => Some(0x2D),
        "delete" | "del" => Some(0x2E),
        ";" => Some(0xBA),
        "=" => Some(0xBB),
        "," => Some(0xBC),
        "-" => Some(0xBD),
        "." => Some(0xBE),
        "/" => Some(0xBF),
        "`" => Some(0xC0),
        "[" => Some(0xDB),
        "\\" => Some(0xDC),
        "]" => Some(0xDD),
        "'" => Some(0xDE),
        _ => {
            let bytes = n.as_bytes();
            if bytes.len() == 1 {
                let b = bytes[0];
                if b.is_ascii_lowercase() {
                    return Some(b.to_ascii_uppercase() as i32);
                }
                if b.is_ascii_digit() {
                    return Some(b as i32);
                }
            }
            if let Some(rest) = n.strip_prefix('f') {
                if let Ok(num) = rest.parse::<i32>() {
                    if (1..=24).contains(&num) {
                        return Some(0x6F + num);
                    }
                }
            }
            if let Some(rest) = n.strip_prefix("num") {
                if let Ok(num) = rest.parse::<i32>() {
                    if (0..=9).contains(&num) {
                        return Some(0x60 + num);
                    }
                }
            }
            None
        }
    }
}

pub fn format_combo(mods: &BTreeSet<String>, key_name: &str) -> String {
    let mut parts: Vec<String> = MOD_ORDER
        .iter()
        .filter(|m| mods.contains(**m))
        .map(|m| (*m).to_string())
        .collect();
    if is_modifier_name(key_name) {
        if parts.is_empty() {
            key_name.to_string()
        } else {
            parts.join("+")
        }
    } else {
        parts.push(key_name.to_string());
        parts.join("+")
    }
}

pub fn parse_combo(combo: &str) -> (BTreeSet<String>, String) {
    let raw = combo.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return (BTreeSet::new(), String::new());
    }
    let parts: Vec<&str> = raw.split('+').map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return (BTreeSet::new(), String::new());
    }
    let mut mods = BTreeSet::new();
    let mut base = String::new();
    for part in &parts {
        let mapped = canonical_modifier(part).unwrap_or(part);
        if is_modifier_name(mapped) && parts.len() > 1 {
            mods.insert(mapped.to_string());
        } else {
            base = mapped.to_string();
        }
    }
    (mods, base)
}

pub fn combo_matches(pressed_mods: &BTreeSet<String>, pressed_key: &str, binding: &str) -> bool {
    let (bind_mods, bind_key) = parse_combo(binding);
    if bind_key.is_empty() || pressed_key != bind_key {
        return false;
    }
    if !bind_mods.is_empty() {
        pressed_mods == &bind_mods
    } else {
        pressed_mods.is_empty()
    }
}

#[derive(Debug, Clone)]
pub enum HotkeyEvent {
    CaptureAndAsk,
    RetryLast,
    ToggleSettings,
    HideAll,
    PauseAutoWrite,
    ClipAutoWrite,
    ToggleClickThrough,
    PanicExit,
    RebindCaptured { field: String, combo: String, cancelled: bool },
}

#[derive(Default)]
pub struct HotkeySharedState {
    pub keybinds: KeybindsConfig,
    pub capturing_field: Option<String>,
    pub autowrite_running_unpaused: bool,
    pub is_hidden: bool,
    pub focused_in_input: bool,
    pub root_hwnd: isize,
}

fn is_vk_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn current_modifiers() -> BTreeSet<String> {
    let mut mods = BTreeSet::new();
    if is_vk_down(0x11) || is_vk_down(0xA2) || is_vk_down(0xA3) {
        mods.insert("ctrl".to_string());
    }
    if is_vk_down(0x12) || is_vk_down(0xA4) || is_vk_down(0xA5) {
        mods.insert("alt".to_string());
    }
    if is_vk_down(0x10) || is_vk_down(0xA0) || is_vk_down(0xA1) {
        mods.insert("shift".to_string());
    }
    if is_vk_down(0x5B) || is_vk_down(0x5C) {
        mods.insert("win".to_string());
    }
    mods
}

pub fn spawn_hotkey_poller(
    shared: Arc<RwLock<HotkeySharedState>>,
    tx: Sender<HotkeyEvent>,
    stop_flag: Arc<AtomicBool>,
) {
    thread::Builder::new()
        .name("antix-hotkeys".into())
        .spawn(move || {
            let mut prev_down = [false; 256];
            // Initialize prev_down so keys already held at launch don't fire immediately
            for vk in 8..=254 {
                prev_down[vk] = is_vk_down(vk as i32);
            }

            while !stop_flag.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(12));
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }

                let mods = current_modifiers();
                for vk in 8..=254usize {
                    // Skip modifier-only VKs (Ctrl/Alt/Shift/Win) for trigger edge detection
                    if matches!(
                        vk,
                        0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5
                    ) {
                        prev_down[vk] = is_vk_down(vk as i32);
                        continue;
                    }

                    let down = is_vk_down(vk as i32);
                    let rising = down && !prev_down[vk];
                    prev_down[vk] = down;

                    if !rising {
                        continue;
                    }
                    let Some(key_name) = vk_to_key_name(vk as i32) else {
                        continue;
                    };

                    let mut guard = shared.write().unwrap();
                    if let Some(field) = guard.capturing_field.take() {
                        let cancelled = key_name == "esc" && mods.is_empty();
                        let combo = format_combo(&mods, &key_name);
                        drop(guard);
                        let _ = tx.send(HotkeyEvent::RebindCaptured {
                            field,
                            combo,
                            cancelled,
                        });
                        continue;
                    }

                    let kb = guard.keybinds.clone();
                    let typing_in_self = !guard.is_hidden
                        && guard.focused_in_input
                        && guard.root_hwnd != 0
                        && get_foreground_hwnd() == guard.root_hwnd;
                    let aw_active = guard.autowrite_running_unpaused;
                    drop(guard);

                    if combo_matches(&mods, &key_name, &kb.panic_key) {
                        if !(typing_in_self && kb.panic_key.len() == 1) {
                            let _ = tx.send(HotkeyEvent::PanicExit);
                            continue;
                        }
                    }

                    if combo_matches(&mods, &key_name, &kb.hide_all_key) {
                        let _ = tx.send(HotkeyEvent::HideAll);
                        continue;
                    }

                    if combo_matches(&mods, &key_name, &kb.pause_autowrite_key) {
                        let _ = tx.send(HotkeyEvent::PauseAutoWrite);
                        continue;
                    }

                    let is_single_plain = key_name.chars().count() == 1 && mods.is_empty();
                    if is_single_plain && (aw_active || typing_in_self) {
                        continue;
                    }

                    if combo_matches(&mods, &key_name, &kb.capture_key) {
                        let _ = tx.send(HotkeyEvent::CaptureAndAsk);
                    } else if combo_matches(&mods, &key_name, &kb.retry_key) {
                        let _ = tx.send(HotkeyEvent::RetryLast);
                    } else if combo_matches(&mods, &key_name, &kb.toggle_settings_key) {
                        let _ = tx.send(HotkeyEvent::ToggleSettings);
                    } else if combo_matches(&mods, &key_name, &kb.clip_autowrite_key) {
                        let _ = tx.send(HotkeyEvent::ClipAutoWrite);
                    } else if combo_matches(&mods, &key_name, &kb.clickthrough_key) {
                        let _ = tx.send(HotkeyEvent::ToggleClickThrough);
                    }
                }
            }
        })
        .ok();
}
