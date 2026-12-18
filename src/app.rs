//! Main AntiX eframe/egui Studio UI and event coordinator.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, TextEdit, Vec2};
use rand::seq::SliceRandom;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::api_client::{
    check_relay_health, query_chat_api, query_vision_api, ApiEvent, ChatMessage, CompletionParams,
};
use crate::autowrite::{estimate_eta_seconds, AutoWriteEvent, AutoWriteManager, StatusKind};
use crate::capture::{capture_region, CapturedImage};
use crate::config::{AntiXConfig, ConfigStore};
use crate::constants::{
    theme, DISCREET_TITLES, HUD_FONTS, HUD_INKS, PROMPT_PRESETS, RANDOM_TITLE_POOL, RELAY_URL,
    UNIFIED_MODELS,
};
use crate::hotkeys::{spawn_hotkey_poller, HotkeyEvent, HotkeySharedState};
use crate::overlays::{
    spawn_area_selector, spawn_target_picker, HudCommand, OverlayEvent, StealthHudHandle,
    ToastCommand, ToastManagerHandle,
};
use crate::widgets::{card_frame, help_badge, range_slider, toggle_switch};
use crate::win32_utils::{
    apply_capture_protection, apply_dark_titlebar, get_clipboard_text, hide_window,
    is_window_minimized, open_folder_in_explorer, set_clipboard_text, set_window_opacity,
    set_window_title, set_window_topmost, show_window, SingleInstanceMutex, TrayCommand, TrayIcon,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Home,
    Chat,
    Prompts,
    Type,
    History,
    System,
}

#[derive(Debug, Clone)]
struct HistoryItem {
    ts: String,
    provider: String,
    model: String,
    reply: String,
}

pub fn pick_runtime_title(setting: &str) -> String {
    let val = setting.trim();
    if val.is_empty() || val == "Auto (Random)" {
        let mut rng = rand::thread_rng();
        return RANDOM_TITLE_POOL
            .choose(&mut rng)
            .copied()
            .unwrap_or("Windows Input Experience")
            .to_string();
    }
    val.to_string()
}

pub struct AntiXApp {
    config_store: ConfigStore,
    cfg: AntiXConfig,
    runtime_title: String,
    root_hwnd: isize,
    win32_initialized: bool,
    instance_mutex: Option<SingleInstanceMutex>,

    active_tab: ActiveTab,
    is_hidden: bool,
    allow_close: bool,
    exiting: bool,

    // Async channels
    api_tx: Sender<ApiEvent>,
    api_rx: Receiver<ApiEvent>,
    aw_rx: Receiver<AutoWriteEvent>,
    hotkey_rx: Receiver<HotkeyEvent>,
    tray_rx: Receiver<TrayCommand>,
    overlay_tx: Sender<OverlayEvent>,
    overlay_rx: Receiver<OverlayEvent>,

    hotkey_shared: Arc<RwLock<HotkeySharedState>>,
    hotkey_stop: Arc<AtomicBool>,
    tray: TrayIcon,
    hud: StealthHudHandle,
    toasts: ToastManagerHandle,
    autowrite: AutoWriteManager,

    // Request tracking
    active_req_id: Arc<AtomicU64>,
    in_flight: bool,
    last_capture_img: Option<CapturedImage>,
    chat_attached_img: Option<CapturedImage>,

    // Chat state
    chat_attach_screen: bool,
    chat_autotype: bool,
    chat_session_messages: Vec<ChatMessage>,
    chat_transcript: Vec<(String, String, String)>, // (ts, speaker, text)
    chat_input: String,

    // Prompts state
    new_prompt_name: String,
    new_prompt_body: String,

    // AutoWrite UI state
    aw_text: String,
    aw_delay_str: String,
    aw_status_text: String,
    aw_status_color: Color32,
    aw_running: bool,
    aw_paused: bool,

    // History & logs
    history: Vec<HistoryItem>,
    history_filter: String,
    debug_logs: Vec<String>,

    // System UI state
    show_keys: bool,
    capturing_key_for: Option<String>,
    max_tokens_str: String,
    autohide_str: String,

    // Footer status
    footer_status: String,
    footer_status_color: Color32,
    last_heartbeat: Instant,
}

impl AntiXApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config_store: ConfigStore,
        instance_mutex: SingleInstanceMutex,
    ) -> Self {
        Self::configure_egui_style(&cc.egui_ctx);

        let cfg = config_store.snapshot();
        let runtime_title = pick_runtime_title(&cfg.stealth.window_title);

        let root_hwnd = cc
            .window_handle()
            .ok()
            .and_then(|wh| match wh.as_raw() {
                RawWindowHandle::Win32(h) => Some(h.hwnd.get() as isize),
                _ => None,
            })
            .unwrap_or(0);

        let (api_tx, api_rx) = mpsc::channel();
        let (aw_tx, aw_rx) = mpsc::channel();
        let (hotkey_tx, hotkey_rx) = mpsc::channel();
        let (tray_tx, tray_rx) = mpsc::channel();
        let (overlay_tx, overlay_rx) = mpsc::channel();

        let hotkey_shared = Arc::new(RwLock::new(HotkeySharedState {
            keybinds: cfg.keybinds.clone(),
            capturing_field: None,
            autowrite_running_unpaused: false,
            is_hidden: false,
            focused_in_input: false,
            root_hwnd,
        }));
        let hotkey_stop = Arc::new(AtomicBool::new(false));
        spawn_hotkey_poller(hotkey_shared.clone(), hotkey_tx, hotkey_stop.clone());

        let tray = TrayIcon::start(&runtime_title, tray_tx);
        let hud = StealthHudHandle::spawn(overlay_tx.clone());
        let toasts = ToastManagerHandle::spawn();
        let autowrite = AutoWriteManager::new(aw_tx);

        // Background UI wake-up thread when hidden so tray/hotkeys execute even if window is hidden
        let ctx_clone = cc.egui_ctx.clone();
        let stop_clone = hotkey_stop.clone();
        std::thread::Builder::new()
            .name("antix-repainter".into())
            .spawn(move || {
                while !stop_clone.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(60));
                    ctx_clone.request_repaint();
                }
            })
            .ok();

        let mut app = Self {
            config_store,
            aw_delay_str: cfg.autowrite.countdown_seconds.to_string(),
            aw_status_text: format!("{}-{} WPM", cfg.autowrite.min_wpm, cfg.autowrite.max_wpm),
            aw_status_color: theme::TEXT_PRIMARY,
            max_tokens_str: cfg.max_tokens.to_string(),
            autohide_str: cfg.stealth.auto_hide_seconds.to_string(),
            cfg,
            runtime_title,
            root_hwnd,
            win32_initialized: false,
            instance_mutex: Some(instance_mutex),

            active_tab: ActiveTab::Home,
            is_hidden: false,
            allow_close: false,
            exiting: false,

            api_tx,
            api_rx,
            aw_rx,
            hotkey_rx,
            tray_rx,
            overlay_tx,
            overlay_rx,

            hotkey_shared,
            hotkey_stop,
            tray,
            hud,
            toasts,
            autowrite,

            active_req_id: Arc::new(AtomicU64::new(0)),
            in_flight: false,
            last_capture_img: None,
            chat_attached_img: None,

            chat_attach_screen: false,
            chat_autotype: false,
            chat_session_messages: Vec::new(),
            chat_transcript: Vec::new(),
            chat_input: String::new(),

            new_prompt_name: String::new(),
            new_prompt_body: String::new(),

            aw_text: String::new(),
            aw_running: false,
            aw_paused: false,

            history: Vec::new(),
            history_filter: String::new(),
            debug_logs: Vec::new(),

            show_keys: false,
            capturing_key_for: None,

            footer_status: "ready".to_string(),
            footer_status_color: theme::TEXT_MUTED,
            last_heartbeat: Instant::now(),
        };

        app.init_win32_chrome();
        app.log_debug(
            "SYSTEM",
            &format!("Initialized (config: {}).", app.config_store.path.display()),
        );
        if app.cfg.stealth.show_preview {
            app.show_preview_hud();
        }
        app
    }

    fn configure_egui_style(ctx: &egui::Context) {
        let mut style = (*ctx.style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = theme::BG_ROOT;
        style.visuals.window_fill = theme::BG_ROOT;
        style.visuals.extreme_bg_color = theme::BG_INPUT;
        style.visuals.faint_bg_color = theme::BG_CARD;
        style.visuals.widgets.noninteractive.bg_fill = theme::BG_CARD;
        style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, theme::BORDER);
        style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, theme::TEXT_MUTED);
        style.visuals.widgets.inactive.bg_fill = theme::BTN;
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, theme::BORDER);
        style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, theme::TEXT_PRIMARY);
        style.visuals.widgets.hovered.bg_fill = theme::BTN_HOVER;
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x3A, 0x3A, 0x48));
        style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, theme::TEXT_PRIMARY);
        style.visuals.widgets.active.bg_fill = theme::BTN_ACTIVE;
        style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, theme::TEXT_PRIMARY);
        style.visuals.selection.bg_fill = Color32::from_rgb(0x3F, 0x3F, 0x4E);
        style.visuals.selection.stroke = Stroke::new(1.0_f32, theme::TEXT_PRIMARY);
        style.spacing.item_spacing = Vec2::new(6.0, 5.0);
        style.spacing.button_padding = Vec2::new(7.0, 3.0);
        ctx.set_style(style);
    }

    fn init_win32_chrome(&mut self) {
        if self.root_hwnd == 0 {
            return;
        }
        set_window_title(self.root_hwnd, &self.runtime_title);
        apply_dark_titlebar(self.root_hwnd);
        set_window_topmost(self.root_hwnd, true);
        set_window_opacity(self.root_hwnd, self.cfg.stealth.window_opacity);
        self.apply_protection_state();
        self.win32_initialized = true;
    }

    fn apply_protection_state(&self) {
        let enabled = self.cfg.stealth.capture_protection;
        apply_capture_protection(self.root_hwnd, enabled);
        self.hud.send(HudCommand::SetProtection(enabled));
        self.toasts.send(ToastCommand::SetProtection(enabled));
    }

    fn log_debug(&mut self, tag: &str, msg: &str) {
        let ts = Local::now().format("%H:%M:%S%.3f");
        self.debug_logs.push(format!("[{ts}] [{tag}] {msg}"));
        if self.debug_logs.len() > 300 {
            self.debug_logs.remove(0);
        }
    }

    fn notify(&self, text: &str) {
        let mode = self.cfg.stealth.notifications_mode.as_str();
        if mode == "off" {
            return;
        }
        self.toasts.send(ToastCommand::Show {
            text: text.to_string(),
            quiet: mode == "quiet",
            capture_protection: self.cfg.stealth.capture_protection,
        });
    }

    fn set_status(&mut self, text: &str, color: Color32) {
        self.footer_status = text.to_string();
        self.footer_status_color = color;
    }

    fn add_history(&mut self, provider_label: &str, model: &str, reply: &str) {
        let ts = Local::now().format("%H:%M:%S").to_string();
        self.history.push(HistoryItem {
            ts,
            provider: provider_label.to_string(),
            model: model.to_string(),
            reply: reply.to_string(),
        });
        if self.history.len() > 100 {
            self.history.remove(0);
        }
    }

    fn save_config(&mut self, notify_user: bool) {
        if let Ok(mt) = self.max_tokens_str.trim().parse::<i32>() {
            self.cfg.max_tokens = mt;
        }
        if let Ok(ah) = self.autohide_str.trim().parse::<i32>() {
            self.cfg.stealth.auto_hide_seconds = ah.max(0);
        }
        if let Ok(dl) = self.aw_delay_str.trim().parse::<i32>() {
            self.cfg.autowrite.countdown_seconds = dl.clamp(0, 15);
        }
        let cfg_clone = self.cfg.clone();
        self.config_store.update(move |c| *c = cfg_clone, true);
        self.cfg = self.config_store.snapshot();
        if let Ok(mut g) = self.hotkey_shared.write() {
            g.keybinds = self.cfg.keybinds.clone();
        }
        if notify_user {
            self.set_status("saved", theme::OK_MUTED);
            self.notify("Settings saved");
        }
    }

    fn show_hud(
        &self,
        text: &str,
        show_actions: bool,
        override_opacity: Option<f32>,
        override_auto_hide: Option<i32>,
    ) {
        let st = &self.cfg.stealth;
        self.hud.send(HudCommand::Show {
            text: text.to_string(),
            opacity: override_opacity.unwrap_or(st.hud_opacity),
            auto_hide_sec: override_auto_hide.unwrap_or(st.auto_hide_seconds),
            x: st.hud_x,
            y: st.hud_y,
            show_actions,
            click_through: st.hud_click_through,
            capture_protection: st.capture_protection,
            font_name: st.hud_font.clone(),
            font_size: st.hud_font_size,
            ink_name: st.hud_ink.clone(),
            shadow: st.hud_shadow,
        });
    }

    fn show_preview_hud(&self) {
        if self.is_hidden || !self.cfg.stealth.show_preview {
            return;
        }
        self.show_hud(
            "Preview · drag anywhere",
            false,
            Some(self.cfg.stealth.hud_opacity),
            Some(0),
        );
    }

    fn hide_preview_hud(&self) {
        if !self.cfg.stealth.show_preview {
            self.hud.send(HudCommand::Hide);
        }
    }

    fn hide_to_tray(&mut self) {
        self.is_hidden = true;
        if let Ok(mut g) = self.hotkey_shared.write() {
            g.is_hidden = true;
        }
        self.hud.send(HudCommand::Hide);
        hide_window(self.root_hwnd);
        self.log_debug("TRAY", "Hidden to system tray.");
    }

    fn hide_everything(&mut self) {
        self.autowrite.stop(true);
        self.is_hidden = true;
        if let Ok(mut g) = self.hotkey_shared.write() {
            g.is_hidden = true;
        }
        self.hud.send(HudCommand::Hide);
        hide_window(self.root_hwnd);
    }

    fn toggle_settings(&mut self) {
        if self.is_hidden {
            self.is_hidden = false;
            if let Ok(mut g) = self.hotkey_shared.write() {
                g.is_hidden = false;
            }
            show_window(self.root_hwnd, true);
            self.init_win32_chrome();
            if self.cfg.stealth.show_preview {
                self.show_preview_hud();
            }
        } else {
            self.hide_to_tray();
        }
    }

    fn toggle_click_through(&mut self) {
        self.cfg.stealth.hud_click_through = !self.cfg.stealth.hud_click_through;
        let enabled = self.cfg.stealth.hud_click_through;
        self.save_config(false);
        self.hud.send(HudCommand::SetClickThrough(enabled));
        self.notify(if enabled {
            "HUD pass-through ON"
        } else {
            "HUD pass-through OFF"
        });
    }

    fn pick_area(&mut self) {
        self.is_hidden = true;
        if let Ok(mut g) = self.hotkey_shared.write() {
            g.is_hidden = true;
        }
        hide_window(self.root_hwnd);
        spawn_area_selector(self.cfg.stealth.capture_protection, self.overlay_tx.clone());
    }

    fn pick_aw_target(&mut self) {
        self.is_hidden = true;
        if let Ok(mut g) = self.hotkey_shared.write() {
            g.is_hidden = true;
        }
        hide_window(self.root_hwnd);
        spawn_target_picker(self.cfg.stealth.capture_protection, self.overlay_tx.clone());
    }

    fn cancel_in_flight(&mut self) {
        if !self.in_flight {
            return;
        }
        self.active_req_id.fetch_add(1, Ordering::AcqRel);
        self.in_flight = false;
        self.set_status("cancelled", theme::TEXT_MUTED);
        self.hud.send(HudCommand::Hide);
        self.log_debug("CANCEL", "In-flight request cancelled.");
    }

    fn trigger_capture_and_ask(&mut self) {
        if self.in_flight {
            return;
        }
        self.save_config(false);
        let reg = self.cfg.region.clone();
        self.set_status("capturing...", theme::WARN_MUTED);
        self.log_debug(
            "CAPTURE",
            &format!("Capturing {},{} ({}x{})...", reg.left, reg.top, reg.width, reg.height),
        );

        let Some(img) = capture_region(reg.left, reg.top, reg.width, reg.height) else {
            self.set_status("capture failed", theme::ERR_MUTED);
            self.log_debug("ERROR", "Screen capture failed.");
            self.show_hud("Capture failed.", true, None, None);
            return;
        };

        self.log_debug(
            "CAPTURE",
            &format!("Captured {}x{} image.", img.width(), img.height()),
        );
        self.last_capture_img = Some(img.clone());
        self.dispatch_vision_query(img);
    }

    fn retry_last_capture(&mut self) {
        if self.in_flight {
            return;
        }
        let Some(img) = self.last_capture_img.clone() else {
            self.notify("No previous capture");
            return;
        };
        self.save_config(false);
        self.log_debug("RETRY", "Re-querying last capture...");
        self.dispatch_vision_query(img);
    }

    fn dispatch_vision_query(&mut self, img: CapturedImage) {
        let req_id = self.active_req_id.fetch_add(1, Ordering::AcqRel) + 1;
        self.in_flight = true;
        self.show_hud("...", false, None, None);

        let (provider, model_name, prov_label) = self.cfg.active_model_info();
        let api_key = self.cfg.resolve_api_key(provider, true);
        let relay_token = self.cfg.resolve_relay_token();

        let params = CompletionParams {
            req_id,
            is_chat: false,
            provider: provider.to_string(),
            provider_label: prov_label.to_string(),
            api_key,
            thinking_mode: self.cfg.thinking_mode.clone(),
            model: model_name,
            max_tokens: self.cfg.max_tokens,
            use_relay: self.cfg.use_relay,
            relay_url: self.cfg.relay_url.clone(),
            relay_token,
            image_max_dim: self.cfg.image_max_dim as u32,
            image_quality: self.cfg.image_quality as u8,
        };

        query_vision_api(
            img.image,
            self.cfg.prompt.clone(),
            params,
            self.active_req_id.clone(),
            self.api_tx.clone(),
        );
    }

    fn send_chat_message(&mut self) {
        if self.in_flight {
            return;
        }
        let user_text = self.chat_input.trim().to_string();
        if user_text.is_empty() && !self.chat_attach_screen {
            self.notify("Type a message or attach screen");
            return;
        }
        self.save_config(false);

        let mut attach_img = None;
        if self.chat_attach_screen {
            if let Some(img) = self.chat_attached_img.take() {
                attach_img = Some(img);
            } else {
                let reg = &self.cfg.region;
                if let Some(img) = capture_region(reg.left, reg.top, reg.width, reg.height) {
                    self.last_capture_img = Some(img.clone());
                    attach_img = Some(img);
                }
            }
        }

        let prompt_for_turn = if user_text.is_empty() {
            "Analyze the attached captured screen area.".to_string()
        } else {
            user_text
        };
        self.chat_input.clear();

        let display_user = if attach_img.is_some() {
            format!("[Screen] {prompt_for_turn}")
        } else {
            prompt_for_turn.clone()
        };
        self.chat_session_messages.push(ChatMessage {
            role: "user".to_string(),
            content: prompt_for_turn,
        });
        if self.chat_session_messages.len() > 24 {
            let excess = self.chat_session_messages.len() - 24;
            self.chat_session_messages.drain(0..excess);
        }

        let ts = Local::now().format("%H:%M").to_string();
        self.chat_transcript
            .push((ts, "You".to_string(), display_user));
        self.chat_attach_screen = false;
        self.chat_attached_img = None;

        let req_id = self.active_req_id.fetch_add(1, Ordering::AcqRel) + 1;
        self.in_flight = true;

        let (provider, model_name, prov_label) = self.cfg.active_model_info();
        let api_key = self.cfg.resolve_api_key(provider, true);
        let relay_token = self.cfg.resolve_relay_token();

        let params = CompletionParams {
            req_id,
            is_chat: true,
            provider: provider.to_string(),
            provider_label: prov_label.to_string(),
            api_key,
            thinking_mode: self.cfg.thinking_mode.clone(),
            model: model_name,
            max_tokens: self.cfg.max_tokens,
            use_relay: self.cfg.use_relay,
            relay_url: self.cfg.relay_url.clone(),
            relay_token,
            image_max_dim: self.cfg.image_max_dim as u32,
            image_quality: self.cfg.image_quality as u8,
        };

        query_chat_api(
            self.chat_session_messages.clone(),
            attach_img.map(|c| c.image),
            params,
            self.active_req_id.clone(),
            self.api_tx.clone(),
        );
    }

    fn last_chat_assistant_reply(&self) -> Option<&str> {
        self.chat_session_messages
            .iter()
            .rev()
            .find(|m| m.role == "assistant" && !m.content.trim().is_empty())
            .map(|m| m.content.trim())
    }

    fn update_aw_eta_preview(&mut self) {
        if self.aw_running {
            return;
        }
        let low = self.cfg.autowrite.min_wpm;
        let high = self.cfg.autowrite.max_wpm;
        if self.aw_text.trim().is_empty() {
            self.aw_status_text = format!("{low}–{high} WPM");
        } else {
            let eta = estimate_eta_seconds(
                &self.aw_text,
                low,
                high,
                self.cfg.autowrite.typo_sim,
                self.cfg.autowrite.human_cadence,
            );
            self.aw_status_text = format!("{low}–{high} WPM · ~{eta}s");
        }
        self.aw_status_color = theme::TEXT_PRIMARY;
    }

    fn start_autowrite(&mut self) {
        self.save_config(false);
        let text = self.aw_text.clone();
        self.autowrite.start(&text, self.cfg.autowrite.clone());
    }

    fn autowrite_from_text(&mut self, text: &str) {
        self.aw_text = text.to_string();
        self.update_aw_eta_preview();
        self.start_autowrite();
    }

    fn autowrite_from_clipboard(&mut self) {
        if self.autowrite.is_running() {
            return;
        }
        let clip = get_clipboard_text();
        if clip.trim().is_empty() {
            self.notify("Clipboard empty");
            return;
        }
        self.aw_text = clip;
        self.update_aw_eta_preview();
        self.start_autowrite();
    }

    fn quit_app(&mut self, panic: bool, ctx: &egui::Context) {
        if self.exiting {
            return;
        }
        self.exiting = true;
        self.allow_close = true;
        self.active_req_id.fetch_add(1, Ordering::AcqRel);
        self.hotkey_stop.store(true, Ordering::Release);
        self.autowrite.stop(true);

        if panic && self.cfg.stealth.clear_clipboard_on_panic {
            set_clipboard_text("");
        }

        self.hud.send(HudCommand::Shutdown);
        self.toasts.send(ToastCommand::Shutdown);
        self.tray.stop();
        if let Some(mut m) = self.instance_mutex.take() {
            m.release();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        if panic {
            std::process::exit(0);
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.api_rx.try_recv() {
            match ev {
                ApiEvent::RelayHealth { ok, msg } => {
                    self.set_status(
                        if ok { "relay ok" } else { "relay error" },
                        if ok { theme::OK_MUTED } else { theme::ERR_MUTED },
                    );
                    self.log_debug("RELAY", &msg);
                    self.notify(&msg);
                }
                ApiEvent::Sent {
                    req_id,
                    is_chat,
                    provider_label,
                    model,
                    mode,
                    provider,
                } => {
                    if req_id != self.active_req_id.load(Ordering::Acquire) {
                        continue;
                    }
                    if is_chat {
                        self.set_status(&format!("chat sent ({provider_label})..."), theme::TEXT_PRIMARY);
                        self.log_debug(
                            "CHAT",
                            &format!("Sent multi-turn chat to {provider_label} ({model})."),
                        );
                    } else {
                        self.set_status(&format!("sent ({provider_label})..."), theme::TEXT_PRIMARY);
                        let extra = if provider == "deepseek" || provider == "groq" {
                            format!(", mode={mode}")
                        } else {
                            String::new()
                        };
                        self.log_debug("SENT", &format!("Sent to {provider_label} ({model}{extra})."));
                        self.notify(&format!("Sent to {model}"));
                    }
                }
                ApiEvent::Received {
                    req_id,
                    is_chat,
                    provider_label,
                    elapsed_ms,
                } => {
                    if req_id != self.active_req_id.load(Ordering::Acquire) {
                        continue;
                    }
                    self.set_status(&format!("received ({elapsed_ms}ms)"), theme::TEXT_PRIMARY);
                    self.log_debug(
                        if is_chat { "CHAT" } else { "RECV" },
                        &format!("{provider_label} responded in {elapsed_ms}ms."),
                    );
                }
                ApiEvent::Done {
                    req_id,
                    is_chat,
                    provider_label,
                    model,
                    text,
                } => {
                    if req_id != self.active_req_id.load(Ordering::Acquire) {
                        continue;
                    }
                    self.in_flight = false;
                    self.set_status("ready", theme::OK_MUTED);
                    if is_chat {
                        self.chat_session_messages.push(ChatMessage {
                            role: "assistant".to_string(),
                            content: text.clone(),
                        });
                        if self.chat_session_messages.len() > 24 {
                            let excess = self.chat_session_messages.len() - 24;
                            self.chat_session_messages.drain(0..excess);
                        }
                        let ts = Local::now().format("%H:%M").to_string();
                        self.chat_transcript
                            .push((ts, format!("AntiX · {model}"), text.clone()));
                        self.add_history(&format!("Chat · {provider_label}"), &model, &text);
                        self.notify("Chat reply ready");
                        if self.chat_autotype {
                            self.autowrite_from_text(&text);
                        }
                    } else {
                        let preview: String = text.replace('\n', " ").chars().take(120).collect();
                        self.log_debug("ANSWER", &preview);
                        self.add_history(&provider_label, &model, &text);
                        self.show_hud(&text, true, None, None);
                        self.notify("Answer ready");
                    }
                }
                ApiEvent::Error {
                    req_id,
                    is_chat,
                    provider_label,
                    msg,
                } => {
                    if req_id != self.active_req_id.load(Ordering::Acquire) {
                        continue;
                    }
                    self.in_flight = false;
                    self.set_status("error", theme::ERR_MUTED);
                    if is_chat {
                        let ts = Local::now().format("%H:%M").to_string();
                        self.chat_transcript
                            .push((ts, "Error".to_string(), msg.clone()));
                        self.log_debug("ERROR", &format!("Chat {provider_label}: {msg}"));
                    } else {
                        self.log_debug("ERROR", &format!("{provider_label}: {msg}"));
                        self.show_hud(&format!("Error: {msg}"), true, None, None);
                    }
                    self.notify(&format!("{provider_label} error"));
                }
            }
        }

        while let Ok(ev) = self.aw_rx.try_recv() {
            match ev {
                AutoWriteEvent::Status {
                    text,
                    kind,
                    update_footer,
                } => {
                    let color = match kind {
                        StatusKind::Ok => theme::OK_MUTED,
                        StatusKind::Warn => theme::WARN_MUTED,
                        StatusKind::Error => theme::ERR_MUTED,
                        StatusKind::Normal => theme::TEXT_PRIMARY,
                    };
                    self.aw_status_text = text.clone();
                    self.aw_status_color = color;
                    if update_footer {
                        self.set_status(&text.to_lowercase(), color);
                    }
                }
                AutoWriteEvent::StateChange { running, paused } => {
                    self.aw_running = running;
                    self.aw_paused = paused;
                    if let Ok(mut g) = self.hotkey_shared.write() {
                        g.autowrite_running_unpaused = running && !paused;
                    }
                    if !running {
                        self.update_aw_eta_preview();
                    }
                }
                AutoWriteEvent::Log { tag, msg } => {
                    self.log_debug(&tag, &msg);
                }
                AutoWriteEvent::Notify(msg) => {
                    self.notify(&msg);
                }
            }
        }

        while let Ok(ev) = self.overlay_rx.try_recv() {
            match ev {
                OverlayEvent::AreaSelected(res) => {
                    if let Some((l, t, w, h)) = res {
                        self.cfg.region.left = l;
                        self.cfg.region.top = t;
                        self.cfg.region.height = h;
                        self.cfg.region.width = w;
                        self.save_config(false);
                        self.notify(&format!("Area set: {w}×{h}"));
                    }
                    self.is_hidden = false;
                    if let Ok(mut g) = self.hotkey_shared.write() {
                        g.is_hidden = false;
                    }
                    show_window(self.root_hwnd, true);
                    self.init_win32_chrome();
                }
                OverlayEvent::TargetPicked(res) => {
                    if let Some((x, y)) = res {
                        self.cfg.autowrite.target_x = x;
                        self.cfg.autowrite.target_y = y;
                        self.cfg.autowrite.auto_click = true;
                        self.save_config(false);
                        self.notify(&format!("Target set: ({x}, {y})"));
                    }
                    self.is_hidden = false;
                    if let Ok(mut g) = self.hotkey_shared.write() {
                        g.is_hidden = false;
                    }
                    show_window(self.root_hwnd, true);
                    self.init_win32_chrome();
                }
                OverlayEvent::HudMoved(nx, ny) => {
                    self.cfg.stealth.hud_x = nx;
                    self.cfg.stealth.hud_y = ny;
                    self.save_config(false);
                }
                OverlayEvent::HudAutoWrite(txt) => {
                    self.autowrite_from_text(&txt);
                }
                OverlayEvent::HudToggleLock => {
                    self.toggle_click_through();
                }
            }
        }

        while let Ok(ev) = self.hotkey_rx.try_recv() {
            match ev {
                HotkeyEvent::CaptureAndAsk => self.trigger_capture_and_ask(),
                HotkeyEvent::RetryLast => self.retry_last_capture(),
                HotkeyEvent::ToggleSettings => self.toggle_settings(),
                HotkeyEvent::HideAll => self.hide_everything(),
                HotkeyEvent::PauseAutoWrite => self.autowrite.toggle_pause(),
                HotkeyEvent::ClipAutoWrite => self.autowrite_from_clipboard(),
                HotkeyEvent::ToggleClickThrough => self.toggle_click_through(),
                HotkeyEvent::PanicExit => self.quit_app(true, ctx),
                HotkeyEvent::RebindCaptured {
                    field,
                    combo,
                    cancelled,
                } => {
                    self.capturing_key_for = None;
                    if !cancelled && !combo.is_empty() {
                        self.set_keybind_field(&field, &combo);
                        self.save_config(false);
                        self.notify(&format!(
                            "Bound {}: {combo}",
                            field.trim_end_matches("_key")
                        ));
                    }
                }
            }
        }

        while let Ok(cmd) = self.tray_rx.try_recv() {
            match cmd {
                TrayCommand::ToggleShowHide => self.toggle_settings(),
                TrayCommand::HideAll => self.hide_everything(),
                TrayCommand::ToggleClickThrough => self.toggle_click_through(),
                TrayCommand::Panic => self.quit_app(true, ctx),
                TrayCommand::Quit => self.quit_app(false, ctx),
            }
        }
    }

    fn keybind_value(&self, field: &str) -> &str {
        match field {
            "capture_key" => &self.cfg.keybinds.capture_key,
            "retry_key" => &self.cfg.keybinds.retry_key,
            "toggle_settings_key" => &self.cfg.keybinds.toggle_settings_key,
            "hide_all_key" => &self.cfg.keybinds.hide_all_key,
            "pause_autowrite_key" => &self.cfg.keybinds.pause_autowrite_key,
            "clip_autowrite_key" => &self.cfg.keybinds.clip_autowrite_key,
            "clickthrough_key" => &self.cfg.keybinds.clickthrough_key,
            "panic_key" => &self.cfg.keybinds.panic_key,
            _ => "",
        }
    }

    fn set_keybind_field(&mut self, field: &str, val: &str) {
        let v = val.trim().to_ascii_lowercase();
        match field {
            "capture_key" => self.cfg.keybinds.capture_key = v,
            "retry_key" => self.cfg.keybinds.retry_key = v,
            "toggle_settings_key" => self.cfg.keybinds.toggle_settings_key = v,
            "hide_all_key" => self.cfg.keybinds.hide_all_key = v,
            "pause_autowrite_key" => self.cfg.keybinds.pause_autowrite_key = v,
            "clip_autowrite_key" => self.cfg.keybinds.clip_autowrite_key = v,
            "clickthrough_key" => self.cfg.keybinds.clickthrough_key = v,
            "panic_key" => self.cfg.keybinds.panic_key = v,
            _ => {}
        }
    }

    fn detect_active_prompt_name(&self) -> String {
        let cur = self.cfg.prompt.trim();
        for (name, body) in PROMPT_PRESETS {
            if body.trim() == cur {
                return (*name).to_string();
            }
        }
        for (name, body) in &self.cfg.custom_prompts {
            if body.trim() == cur {
                return name.clone();
            }
        }
        "Custom".to_string()
    }

    fn all_prompt_names(&self) -> Vec<String> {
        let mut names: Vec<String> = PROMPT_PRESETS.iter().map(|(n, _)| (*n).to_string()).collect();
        for k in self.cfg.custom_prompts.keys() {
            if !names.contains(k) {
                names.push(k.clone());
            }
        }
        names
    }

    fn render_model_selector(&mut self, ui: &mut egui::Ui, id_salt: &str, width: f32) {
        let current_label = self.cfg.selected_model_label.clone();
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(RichText::new(&current_label).size(10.5).color(theme::TEXT_PRIMARY))
            .width(width)
            .show_ui(ui, |ui| {
                for entry in UNIFIED_MODELS {
                    let selected = entry.label == self.cfg.selected_model_label;
                    if ui
                        .selectable_label(
                            selected,
                            RichText::new(entry.label).size(10.5).color(theme::TEXT_PRIMARY),
                        )
                        .clicked()
                    {
                        self.cfg.selected_model_label = entry.label.to_string();
                        self.save_config(false);
                    }
                }
            });
    }

    fn render_home_tab(&mut self, ui: &mut egui::Ui) {
        // 1) Model Selector Card
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Model").size(10.5).color(theme::TEXT_MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("built-in keys active")
                            .size(9.5)
                            .color(theme::TEXT_DIM),
                    );
                });
            });
            let w = ui.available_width();
            self.render_model_selector(ui, "home_model_combo", w);
        });

        // 2) Capture Region + Actions Card
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let reg = &self.cfg.region;
                ui.label(
                    RichText::new(format!(
                        "Area: {},{} ({}×{})",
                        reg.left, reg.top, reg.width, reg.height
                    ))
                    .size(10.5)
                    .color(theme::TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.in_flight {
                        let cancel_btn = egui::Button::new(
                            RichText::new("Cancel").size(10.0).strong().color(theme::TEXT_DANGER),
                        )
                        .fill(theme::BTN_DANGER);
                        if ui.add(cancel_btn).clicked() {
                            self.cancel_in_flight();
                        }
                    }
                    if ui
                        .add(egui::Button::new(RichText::new("Area").size(10.0)).fill(theme::BTN))
                        .clicked()
                    {
                        self.pick_area();
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Retry").size(10.0).color(theme::TEXT_MUTED),
                            )
                            .fill(theme::BTN),
                        )
                        .clicked()
                    {
                        self.retry_last_capture();
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Ask").size(10.0).strong().color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BTN_ACTIVE),
                        )
                        .clicked()
                    {
                        self.trigger_capture_and_ask();
                    }
                });
            });
        });

        // 3) Prompt Quick Selector + Textbox
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let active_name = self.detect_active_prompt_name();
            let prompt_names = self.all_prompt_names();
            ui.horizontal(|ui| {
                ui.label(RichText::new("Prompt").size(10.5).color(theme::TEXT_MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("quick_preset_combo")
                        .selected_text(RichText::new(&active_name).size(10.0).color(theme::TEXT_PRIMARY))
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for pname in &prompt_names {
                                if ui
                                    .selectable_label(
                                        *pname == active_name,
                                        RichText::new(pname).size(10.0),
                                    )
                                    .clicked()
                                {
                                    let text = PROMPT_PRESETS
                                        .iter()
                                        .find(|(n, _)| n == pname)
                                        .map(|(_, b)| (*b).to_string())
                                        .or_else(|| self.cfg.custom_prompts.get(pname).cloned());
                                    if let Some(t) = text {
                                        self.cfg.prompt = t;
                                        self.save_config(false);
                                        self.set_status(&format!("prompt: {pname}"), theme::TEXT_PRIMARY);
                                        self.notify(&format!("Prompt: {pname}"));
                                    }
                                }
                            }
                        });
                });
            });
            egui::ScrollArea::vertical()
                .id_salt("home_prompt_scroll")
                .max_height(68.0)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut self.cfg.prompt)
                            .desired_width(f32::INFINITY)
                            .desired_rows(3)
                            .font(egui::FontId::proportional(10.5))
                            .text_color(theme::TEXT_PRIMARY),
                    );
                });
        });

        // 4) Stealth & Quiet Display Controls
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());

            // HUD Opacity + Hide (s)
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "HUD Opacity: {}%",
                        (self.cfg.stealth.hud_opacity * 100.0).round() as i32
                    ))
                    .size(10.5)
                    .color(theme::TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    help_badge(
                        ui,
                        "HUD Auto-Hide (Seconds)",
                        "Seconds before a floating HUD answer automatically fades out.",
                        "Set 0 to keep HUD answers visible until manually replaced or closed.",
                        None,
                    );
                    if ui
                        .add(
                            TextEdit::singleline(&mut self.autohide_str)
                                .desired_width(34.0)
                                .font(egui::FontId::proportional(10.0)),
                        )
                        .changed()
                    {
                        if let Ok(v) = self.autohide_str.trim().parse::<i32>() {
                            self.cfg.stealth.auto_hide_seconds = v.max(0);
                        }
                    }
                    ui.label(RichText::new("Hide (s):").size(9.5).color(theme::TEXT_DIM));
                });
            });

            if ui
                .add(
                    egui::Slider::new(&mut self.cfg.stealth.hud_opacity, 0.04..=0.95)
                        .show_value(false)
                        .step_by(0.01),
                )
                .changed()
            {
                self.hud.send(HudCommand::SetStyle {
                    opacity: Some(self.cfg.stealth.hud_opacity),
                    font_name: None,
                    font_size: None,
                    ink_name: None,
                    shadow: None,
                });
            }

            // Window Opacity
            ui.label(
                RichText::new(format!(
                    "Window Opacity: {}%",
                    (self.cfg.stealth.window_opacity * 100.0).round() as i32
                ))
                .size(10.5)
                .color(theme::TEXT_MUTED),
            );
            if ui
                .add(
                    egui::Slider::new(&mut self.cfg.stealth.window_opacity, 0.35..=1.0)
                        .show_value(false)
                        .step_by(0.01),
                )
                .changed()
            {
                set_window_opacity(self.root_hwnd, self.cfg.stealth.window_opacity);
            }

            // Capture Guard & HUD Pass-Through
            ui.horizontal(|ui| {
                if toggle_switch(ui, &mut self.cfg.stealth.capture_protection, "Capture Guard")
                    .changed()
                {
                    let enabled = self.cfg.stealth.capture_protection;
                    self.save_config(false);
                    self.apply_protection_state();
                    self.notify(if enabled {
                        "Capture guard ON"
                    } else {
                        "Capture guard OFF"
                    });
                }
                help_badge(
                    ui,
                    "Capture Guard",
                    "Shields all AntiX windows, HUD, overlays, and tooltips from screenshots and screen shares (Discord/OBS/Snipping Tool).",
                    "Keep ON whenever sharing your screen; footer shows '· shielded' while active.",
                    None,
                );
                ui.add_space(6.0);
                if toggle_switch(
                    ui,
                    &mut self.cfg.stealth.hud_click_through,
                    "HUD Pass-Through",
                )
                .changed()
                {
                    let enabled = self.cfg.stealth.hud_click_through;
                    self.save_config(false);
                    self.hud.send(HudCommand::SetClickThrough(enabled));
                    self.notify(if enabled {
                        "HUD pass-through ON"
                    } else {
                        "HUD pass-through OFF"
                    });
                }
                help_badge(
                    ui,
                    "HUD Pass-Through (F2)",
                    "Makes the floating HUD ignore mouse clicks so you can click directly through it onto windows underneath.",
                    "Toggle ON/OFF here or press F2 anytime (turn OFF briefly to drag the HUD).",
                    None,
                );
            });

            // HUD Preview & Alerts
            ui.horizontal(|ui| {
                if toggle_switch(ui, &mut self.cfg.stealth.show_preview, "HUD Preview").changed() {
                    let on = self.cfg.stealth.show_preview;
                    self.save_config(false);
                    if on {
                        self.show_preview_hud();
                    } else {
                        self.hide_preview_hud();
                    }
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Alerts:").size(10.0).color(theme::TEXT_DIM));
                let cur_alert = match self.cfg.stealth.notifications_mode.as_str() {
                    "standard" => "Standard",
                    "off" => "Off",
                    _ => "Quiet",
                };
                egui::ComboBox::from_id_salt("alerts_mode_combo")
                    .selected_text(RichText::new(cur_alert).size(10.0).color(theme::TEXT_PRIMARY))
                    .width(76.0)
                    .show_ui(ui, |ui| {
                        for (lbl, val) in [("Quiet", "quiet"), ("Standard", "standard"), ("Off", "off")] {
                            if ui.selectable_label(cur_alert == lbl, lbl).clicked() {
                                self.cfg.stealth.notifications_mode = val.to_string();
                                self.save_config(false);
                            }
                        }
                    });
            });

            // Font, Size, Ink, Shadow
            ui.horizontal(|ui| {
                let cur_font = self.cfg.stealth.hud_font.clone();
                let mut style_changed = false;
                egui::ComboBox::from_id_salt("hud_font_combo")
                    .selected_text(RichText::new(&cur_font).size(9.5).color(theme::TEXT_PRIMARY))
                    .width(122.0)
                    .show_ui(ui, |ui| {
                        for f in HUD_FONTS {
                            if ui.selectable_label(cur_font == *f, *f).clicked() {
                                self.cfg.stealth.hud_font = (*f).to_string();
                                style_changed = true;
                            }
                        }
                    });

                let cur_size = format!("{}px", self.cfg.stealth.hud_font_size);
                egui::ComboBox::from_id_salt("hud_size_combo")
                    .selected_text(RichText::new(&cur_size).size(9.5).color(theme::TEXT_PRIMARY))
                    .width(50.0)
                    .show_ui(ui, |ui| {
                        for sz in [11, 12, 14, 16, 18, 20] {
                            let lbl = format!("{sz}px");
                            if ui
                                .selectable_label(self.cfg.stealth.hud_font_size == sz, &lbl)
                                .clicked()
                            {
                                self.cfg.stealth.hud_font_size = sz;
                                style_changed = true;
                            }
                        }
                    });

                let cur_ink = self.cfg.stealth.hud_ink.clone();
                egui::ComboBox::from_id_salt("hud_ink_combo")
                    .selected_text(RichText::new(&cur_ink).size(9.5).color(theme::TEXT_PRIMARY))
                    .width(62.0)
                    .show_ui(ui, |ui| {
                        for ink in HUD_INKS {
                            if ui.selectable_label(cur_ink == *ink, *ink).clicked() {
                                self.cfg.stealth.hud_ink = (*ink).to_string();
                                style_changed = true;
                            }
                        }
                    });

                if toggle_switch(ui, &mut self.cfg.stealth.hud_shadow, "Shadow").changed() {
                    style_changed = true;
                }

                if style_changed {
                    self.save_config(false);
                    self.hud.send(HudCommand::SetStyle {
                        opacity: None,
                        font_name: Some(self.cfg.stealth.hud_font.clone()),
                        font_size: Some(self.cfg.stealth.hud_font_size),
                        ink_name: Some(self.cfg.stealth.hud_ink.clone()),
                        shadow: Some(self.cfg.stealth.hud_shadow),
                    });
                }
            });
        });
    }

    fn render_chat_tab(&mut self, ui: &mut egui::Ui) {
        // 1) Model + Snap/Attach
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Model").size(10.0).color(theme::TEXT_MUTED));
                let w = (ui.available_width() - 56.0).max(150.0);
                self.render_model_selector(ui, "chat_model_combo", w);
                if ui
                    .add(
                        egui::Button::new(RichText::new("Clear").size(9.5).color(theme::TEXT_MUTED))
                            .fill(theme::BTN),
                    )
                    .clicked()
                {
                    self.chat_session_messages.clear();
                    self.chat_transcript.clear();
                    self.chat_attached_img = None;
                    self.chat_attach_screen = false;
                    self.log_debug("CHAT", "Cleared Chat thread.");
                }
            });

            ui.horizontal(|ui| {
                if toggle_switch(ui, &mut self.chat_attach_screen, "Attach Screen").changed() {
                    if self.chat_attach_screen && self.chat_attached_img.is_none() {
                        self.chat_attached_img = self.last_capture_img.clone();
                    } else if !self.chat_attach_screen {
                        self.chat_attached_img = None;
                    }
                }
                if ui
                    .add(egui::Button::new(RichText::new("Snap").size(9.5)).fill(theme::BTN))
                    .clicked()
                {
                    let reg = &self.cfg.region;
                    if let Some(img) = capture_region(reg.left, reg.top, reg.width, reg.height) {
                        self.log_debug(
                            "CHAT",
                            &format!("Captured {}x{} snapshot for Chat.", img.width(), img.height()),
                        );
                        self.last_capture_img = Some(img.clone());
                        self.chat_attached_img = Some(img);
                        self.chat_attach_screen = true;
                    } else {
                        self.notify("Capture failed");
                        self.log_debug("CHAT", "Snap capture failed.");
                    }
                }
                help_badge(
                    ui,
                    "Attach Screen / Snap",
                    "Chat sends text only by default. Turn Attach Screen ON (or click Snap) to include your saved screen Area with the next message.",
                    "Resets back to text-only automatically after your message sends.",
                    None,
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (status_txt, status_col) = if self.chat_attach_screen {
                        if let Some(img) = self.chat_attached_img.as_ref().or(self.last_capture_img.as_ref()) {
                            (
                                format!("image attached ({}×{})", img.width(), img.height()),
                                theme::OK_MUTED,
                            )
                        } else {
                            ("will capture Area on Send".to_string(), theme::WARN_MUTED)
                        }
                    } else {
                        ("text only".to_string(), theme::TEXT_DIM)
                    };
                    ui.label(RichText::new(status_txt).size(9.5).color(status_col));
                });
            });
        });

        // 2) Quick AutoWrite controls
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "AutoWrite: {}–{} WPM",
                        self.cfg.autowrite.min_wpm, self.cfg.autowrite.max_wpm
                    ))
                    .size(9.5)
                    .strong()
                    .color(theme::TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    help_badge(
                        ui,
                        "Auto-Type Replies",
                        "When enabled, every new AI answer in Chat automatically starts typing after the Delay countdown.",
                        "Turn ON, set a 2–5s Delay, then focus the app where you want replies typed.",
                        None,
                    );
                    toggle_switch(ui, &mut self.chat_autotype, "Auto-Type");
                    if ui
                        .add(
                            TextEdit::singleline(&mut self.aw_delay_str)
                                .desired_width(28.0)
                                .font(egui::FontId::proportional(9.5)),
                        )
                        .changed()
                    {
                        if let Ok(d) = self.aw_delay_str.trim().parse::<i32>() {
                            self.cfg.autowrite.countdown_seconds = d.clamp(0, 15);
                        }
                    }
                    ui.label(RichText::new("Delay (s):").size(9.5).color(theme::TEXT_DIM));
                });
            });

            if range_slider(
                ui,
                "chat_aw_slider",
                60,
                350,
                &mut self.cfg.autowrite.min_wpm,
                &mut self.cfg.autowrite.max_wpm,
                20.0,
            ) {
                self.update_aw_eta_preview();
            }

            ui.horizontal(|ui| {
                let mut changed = false;
                changed |= toggle_switch(ui, &mut self.cfg.autowrite.typo_sim, "Typos").changed();
                changed |= toggle_switch(ui, &mut self.cfg.autowrite.human_cadence, "Cadence").changed();
                help_badge(
                    ui,
                    "Human Word Cadence",
                    "Adds natural micro-pauses on spaces, punctuation, and thought breaks instead of robotic constant speed.",
                    "Keep ON for human-looking typing rhythm.",
                    None,
                );
                changed |= toggle_switch(ui, &mut self.cfg.autowrite.auto_click, "Click").changed();
                help_badge(
                    ui,
                    "Auto-Click Before Typing",
                    "Left-clicks your picked (X,Y) target coordinate automatically right before typing begins.",
                    "Click the (X,Y) coordinate button on the right to pick any input box on screen.",
                    None,
                );
                if changed {
                    self.save_config(false);
                    self.update_aw_eta_preview();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let coord = format!(
                        "({},{})",
                        self.cfg.autowrite.target_x, self.cfg.autowrite.target_y
                    );
                    if ui
                        .add(
                            egui::Button::new(RichText::new(coord).size(9.5).color(theme::TEXT_MUTED))
                                .fill(theme::BTN),
                        )
                        .clicked()
                    {
                        self.pick_aw_target();
                    }
                });
            });
        });

        // 3) Conversation Transcript
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("chat_transcript_scroll")
                .max_height(130.0)
                .min_scrolled_height(120.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if self.chat_transcript.is_empty() {
                        ui.label(
                            RichText::new("Start a conversation below or attach a screen Area.")
                                .size(10.0)
                                .color(theme::TEXT_DIM),
                        );
                    } else {
                        for (ts, speaker, text) in &self.chat_transcript {
                            ui.label(
                                RichText::new(format!("[{ts}] {speaker}:"))
                                    .size(9.5)
                                    .strong()
                                    .color(theme::TEXT_MUTED),
                            );
                            ui.label(RichText::new(text).size(10.0).color(theme::TEXT_PRIMARY));
                            ui.separator();
                        }
                    }
                });
        });

        // 4) Reply actions
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Type Last").size(9.5).strong().color(theme::TEXT_PRIMARY),
                    )
                    .fill(theme::BTN_ACTIVE),
                )
                .clicked()
            {
                if let Some(reply) = self.last_chat_assistant_reply().map(|s| s.to_string()) {
                    self.autowrite_from_text(&reply);
                } else {
                    self.notify("No Chat reply yet");
                }
            }

            let pause_lbl = if self.aw_paused { "Resume" } else { "Pause" };
            let pause_bg = if self.aw_paused {
                theme::BTN_ACTIVE
            } else {
                theme::BTN
            };
            if ui
                .add(egui::Button::new(RichText::new(pause_lbl).size(9.5)).fill(pause_bg))
                .clicked()
            {
                self.autowrite.toggle_pause();
            }

            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Stop").size(9.5).strong().color(theme::TEXT_DANGER),
                    )
                    .fill(theme::BTN_DANGER),
                )
                .clicked()
            {
                self.autowrite.stop(false);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("HUD").size(9.5).color(theme::TEXT_MUTED))
                            .fill(theme::BTN),
                    )
                    .clicked()
                {
                    if let Some(reply) = self.last_chat_assistant_reply().map(|s| s.to_string()) {
                        self.show_hud(&reply, true, None, None);
                    } else {
                        self.notify("No Chat reply yet");
                    }
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Copy Last").size(9.5).color(theme::TEXT_MUTED),
                        )
                        .fill(theme::BTN),
                    )
                    .clicked()
                {
                    if let Some(reply) = self.last_chat_assistant_reply().map(|s| s.to_string()) {
                        set_clipboard_text(&reply);
                        self.notify("Chat reply copied");
                    } else {
                        self.notify("No Chat reply yet");
                    }
                }
            });
        });

        // 5) Composer
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let comp_w = (ui.available_width() - 62.0).max(160.0);
                let resp = ui.add_sized(
                    [comp_w, 42.0],
                    TextEdit::multiline(&mut self.chat_input)
                        .hint_text("Message AntiX...")
                        .font(egui::FontId::proportional(10.0)),
                );
                let enter_pressed = resp.has_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                if enter_pressed && !self.in_flight {
                    self.send_chat_message();
                }

                let (btn_txt, btn_fill, btn_col) = if self.in_flight {
                    ("Cancel", theme::BTN_DANGER, theme::TEXT_DANGER)
                } else {
                    ("Send", theme::BTN_ACTIVE, theme::TEXT_PRIMARY)
                };
                if ui
                    .add_sized(
                        [54.0, 32.0],
                        egui::Button::new(RichText::new(btn_txt).size(10.0).strong().color(btn_col))
                            .fill(btn_fill),
                    )
                    .clicked()
                {
                    if self.in_flight {
                        self.cancel_in_flight();
                    } else {
                        self.send_chat_message();
                    }
                }
            });
        });
    }

    fn render_prompts_tab(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("New Custom Prompt")
                        .size(10.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Add Preset")
                                    .size(9.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BTN_ACTIVE),
                        )
                        .clicked()
                    {
                        let name = self.new_prompt_name.trim().to_string();
                        let body = self.new_prompt_body.trim().to_string();
                        if name.is_empty() || body.is_empty() {
                            self.notify("Enter preset name and prompt text");
                        } else if PROMPT_PRESETS.iter().any(|(n, _)| *n == name) {
                            self.notify("Cannot overwrite built-in preset");
                        } else {
                            self.cfg.custom_prompts.insert(name.clone(), body);
                            self.new_prompt_name.clear();
                            self.new_prompt_body.clear();
                            self.save_config(false);
                            self.notify(&format!("Saved preset '{name}'"));
                        }
                    }
                });
            });
            ui.add(
                TextEdit::singleline(&mut self.new_prompt_name)
                    .desired_width(f32::INFINITY)
                    .hint_text("Preset name (e.g. Concise Bio)")
                    .font(egui::FontId::proportional(10.0)),
            );
            ui.add(
                TextEdit::multiline(&mut self.new_prompt_body)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2)
                    .font(egui::FontId::proportional(10.0)),
            );
        });

        let cur_prompt = self.cfg.prompt.trim().to_string();
        let mut items: Vec<(String, String, bool)> = PROMPT_PRESETS
            .iter()
            .map(|(n, b)| ((*n).to_string(), (*b).to_string(), false))
            .collect();
        for (k, v) in &self.cfg.custom_prompts {
            items.push((k.clone(), v.clone(), true));
        }

        let mut apply_item: Option<(String, String)> = None;
        let mut copy_item: Option<(String, String)> = None;
        let mut delete_name: Option<String> = None;

        egui::ScrollArea::vertical()
            .id_salt("prompts_scroll")
            .max_height(280.0)
            .show(ui, |ui| {
                for (pname, ptext, is_custom) in &items {
                    card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let title = if *is_custom {
                                format!("{pname} (custom)")
                            } else {
                                pname.clone()
                            };
                            ui.label(
                                RichText::new(title)
                                    .size(10.0)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            );
                            if ptext.trim() == cur_prompt {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new("active").size(9.5).color(theme::OK_MUTED));
                                });
                            }
                        });
                        let preview: String = ptext.chars().take(260).collect();
                        ui.label(RichText::new(preview).size(9.5).color(theme::TEXT_MUTED));
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Use")
                                            .size(9.5)
                                            .strong()
                                            .color(theme::TEXT_PRIMARY),
                                    )
                                    .fill(theme::BTN_ACTIVE),
                                )
                                .clicked()
                            {
                                apply_item = Some((pname.clone(), ptext.clone()));
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Copy").size(9.5).color(theme::TEXT_MUTED),
                                    )
                                    .fill(theme::BTN),
                                )
                                .clicked()
                            {
                                copy_item = Some((pname.clone(), ptext.clone()));
                            }
                            if *is_custom {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Delete")
                                                    .size(9.5)
                                                    .color(theme::TEXT_DANGER),
                                            )
                                            .fill(theme::BTN_DANGER),
                                        )
                                        .clicked()
                                    {
                                        delete_name = Some(pname.clone());
                                    }
                                });
                            }
                        });
                    });
                }
            });

        if let Some((name, text)) = apply_item {
            self.cfg.prompt = text;
            self.save_config(false);
            self.set_status(&format!("prompt: {name}"), theme::TEXT_PRIMARY);
            self.notify(&format!("Prompt: {name}"));
        }
        if let Some((name, text)) = copy_item {
            set_clipboard_text(&text);
            self.notify(&format!("Copied '{name}'"));
        }
        if let Some(name) = delete_name {
            self.cfg.custom_prompts.remove(&name);
            self.save_config(false);
            self.notify(&format!("Deleted '{name}'"));
        }
    }

    fn render_type_tab(&mut self, ui: &mut egui::Ui) {
        // 1) Action Header
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&self.aw_status_text)
                        .size(10.5)
                        .strong()
                        .color(self.aw_status_color),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Clear").size(9.5).color(theme::TEXT_MUTED),
                            )
                            .fill(theme::BTN),
                        )
                        .clicked()
                    {
                        self.aw_text.clear();
                        self.update_aw_eta_preview();
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Stop")
                                    .size(9.5)
                                    .strong()
                                    .color(theme::TEXT_DANGER),
                            )
                            .fill(theme::BTN_DANGER),
                        )
                        .clicked()
                    {
                        self.autowrite.stop(false);
                    }
                    let pause_lbl = if self.aw_paused { "Resume" } else { "Pause" };
                    let pause_bg = if self.aw_paused {
                        theme::BTN_ACTIVE
                    } else {
                        theme::BTN
                    };
                    if ui
                        .add(egui::Button::new(RichText::new(pause_lbl).size(9.5)).fill(pause_bg))
                        .clicked()
                    {
                        self.autowrite.toggle_pause();
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Write")
                                    .size(9.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BTN_ACTIVE),
                        )
                        .clicked()
                    {
                        self.start_autowrite();
                    }
                });
            });
        });

        // 2) Speed & Options Card
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Speed (60–350 WPM): {} – {}",
                        self.cfg.autowrite.min_wpm, self.cfg.autowrite.max_wpm
                    ))
                    .size(10.0)
                    .color(theme::TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            TextEdit::singleline(&mut self.aw_delay_str)
                                .desired_width(32.0)
                                .font(egui::FontId::proportional(9.5)),
                        )
                        .changed()
                    {
                        if let Ok(d) = self.aw_delay_str.trim().parse::<i32>() {
                            self.cfg.autowrite.countdown_seconds = d.clamp(0, 15);
                        }
                    }
                    ui.label(RichText::new("Delay (s):").size(9.5).color(theme::TEXT_DIM));
                });
            });

            if range_slider(
                ui,
                "type_aw_slider",
                60,
                350,
                &mut self.cfg.autowrite.min_wpm,
                &mut self.cfg.autowrite.max_wpm,
                22.0,
            ) {
                self.update_aw_eta_preview();
            }

            ui.horizontal(|ui| {
                let mut changed = false;
                changed |= toggle_switch(ui, &mut self.cfg.autowrite.typo_sim, "Typos").changed();
                help_badge(
                    ui,
                    "Simulated Typos",
                    "Injects occasional realistic adjacent-key mistakes and immediately fixes them with Backspace.",
                    "Toggle ON for extra realism or OFF for zero-correction typing.",
                    None,
                );
                changed |= toggle_switch(ui, &mut self.cfg.autowrite.human_cadence, "Cadence").changed();
                help_badge(
                    ui,
                    "Human Word Cadence",
                    "Adds natural micro-pauses on spaces, punctuation, and thought breaks instead of robotic constant speed.",
                    "Keep ON for natural human typing rhythm.",
                    None,
                );
                changed |= toggle_switch(ui, &mut self.cfg.autowrite.auto_click, "Click").changed();
                help_badge(
                    ui,
                    "Auto-Click Before Typing",
                    "Left-clicks your saved (X,Y) coordinate automatically right before typing begins.",
                    "Click the (X,Y) button on the right to pick any input box on screen.",
                    None,
                );
                if changed {
                    self.save_config(false);
                    self.update_aw_eta_preview();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let coord = format!(
                        "({},{})",
                        self.cfg.autowrite.target_x, self.cfg.autowrite.target_y
                    );
                    if ui
                        .add(
                            egui::Button::new(RichText::new(coord).size(9.5).color(theme::TEXT_MUTED))
                                .fill(theme::BTN),
                        )
                        .clicked()
                    {
                        self.pick_aw_target();
                    }
                });
            });
        });

        // 3) Textarea
        egui::ScrollArea::vertical()
            .id_salt("autowrite_text_scroll")
            .max_height(215.0)
            .show(ui, |ui| {
                if ui
                    .add_sized(
                        [ui.available_width(), 205.0],
                        TextEdit::multiline(&mut self.aw_text)
                            .hint_text("Paste or type text to AutoWrite...")
                            .font(egui::FontId::proportional(10.5)),
                    )
                    .changed()
                {
                    self.update_aw_eta_preview();
                }
            });

        let chars = self.aw_text.chars().count();
        let words = self.aw_text.split_whitespace().count();
        ui.label(
            RichText::new(format!("{chars} chars · {words} words"))
                .size(9.5)
                .color(theme::TEXT_DIM),
        );
    }

    fn render_history_tab(&mut self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("History ({})", self.history.len()))
                        .size(10.5)
                        .strong()
                        .color(theme::TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Clear").size(9.5).color(theme::TEXT_MUTED),
                            )
                            .fill(theme::BTN),
                        )
                        .clicked()
                    {
                        self.history.clear();
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Copy All").size(9.5).color(theme::TEXT_MUTED),
                            )
                            .fill(theme::BTN),
                        )
                        .clicked()
                    {
                        let formatted: String = self
                            .history
                            .iter()
                            .map(|x| {
                                format!(
                                    "[{}] {} ({})\n{}\n{}\n",
                                    x.ts,
                                    x.provider,
                                    x.model,
                                    x.reply,
                                    "-".repeat(38)
                                )
                            })
                            .collect();
                        set_clipboard_text(&formatted);
                        self.notify("History copied");
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Type Latest")
                                    .size(9.5)
                                    .strong()
                                    .color(theme::TEXT_PRIMARY),
                            )
                            .fill(theme::BTN_ACTIVE),
                        )
                        .clicked()
                    {
                        if let Some(last) = self.history.last().map(|x| x.reply.clone()) {
                            self.aw_text = last;
                            self.update_aw_eta_preview();
                            self.active_tab = ActiveTab::Type;
                        } else {
                            self.notify("No history yet");
                        }
                    }
                });
            });
        });

        ui.add(
            TextEdit::singleline(&mut self.history_filter)
                .desired_width(f32::INFINITY)
                .hint_text("Filter history...")
                .font(egui::FontId::proportional(10.0)),
        );

        let q = self.history_filter.trim().to_ascii_lowercase();
        let mut combined = String::new();
        for item in &self.history {
            let block = format!(
                "[{}] {} ({})\n{}\n{}\n",
                item.ts,
                item.provider,
                item.model,
                item.reply,
                "─".repeat(38)
            );
            if q.is_empty() || block.to_ascii_lowercase().contains(&q) {
                combined.push_str(&block);
            }
        }

        card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("history_scroll")
                .max_height(290.0)
                .min_scrolled_height(275.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if combined.is_empty() {
                        ui.label(
                            RichText::new("No matching history entries.")
                                .size(10.0)
                                .color(theme::TEXT_DIM),
                        );
                    } else {
                        ui.add(
                            TextEdit::multiline(&mut combined.as_str())
                                .desired_width(f32::INFINITY)
                                .font(egui::FontId::proportional(10.0)),
                        );
                    }
                });
        });
    }

    fn render_system_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("system_scroll")
            .max_height(395.0)
            .show(ui, |ui| {
                // 1) Keybinds Card
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Keybinds (supports combos like ctrl+shift+x, esc cancels)")
                                .size(9.5)
                                .color(theme::TEXT_DIM),
                        );
                        help_badge(
                            ui,
                            "Global Keybinds & Hotkeys",
                            "Click any keybind button and press a single key or combo (e.g. ctrl+shift+x). Esc cancels.",
                            "Clip AW (F6) types clipboard text; Pass-Thru (F2) locks HUD clicks; Hide All (F10) hides everything; Panic Exit (F8) exits immediately.",
                            None,
                        );
                    });

                    let kb_fields = [
                        ("capture_key", "Capture"),
                        ("retry_key", "Retry"),
                        ("toggle_settings_key", "Show/Hide"),
                        ("hide_all_key", "Hide All"),
                        ("pause_autowrite_key", "Pause AW"),
                        ("clip_autowrite_key", "Clip AW"),
                        ("clickthrough_key", "Pass-Thru"),
                        ("panic_key", "Panic Exit"),
                    ];
                    egui::Grid::new("kb_grid")
                        .num_columns(4)
                        .spacing([6.0, 4.0])
                        .show(ui, |ui| {
                            for (idx, (field, label)) in kb_fields.iter().enumerate() {
                                let is_panic = *field == "panic_key";
                                let capturing = self.capturing_key_for.as_deref() == Some(*field);
                                let val = if capturing {
                                    "Press key...".to_string()
                                } else {
                                    self.keybind_value(field).to_string()
                                };
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(*label)
                                            .size(9.0)
                                            .color(if is_panic { theme::TEXT_DANGER } else { theme::TEXT_DIM }),
                                    );
                                    let btn = egui::Button::new(
                                        RichText::new(val)
                                            .size(9.5)
                                            .strong()
                                            .color(if is_panic { theme::TEXT_DANGER } else { theme::TEXT_PRIMARY }),
                                    )
                                    .min_size(Vec2::new(88.0, 20.0))
                                    .fill(if is_panic { theme::BTN_DANGER } else { theme::BTN });
                                    if ui.add(btn).clicked() {
                                        self.capturing_key_for = Some((*field).to_string());
                                        if let Ok(mut g) = self.hotkey_shared.write() {
                                            g.capturing_field = Some((*field).to_string());
                                        }
                                    }
                                });
                                if idx % 4 == 3 {
                                    ui.end_row();
                                }
                            }
                        });
                });

                // 2) API Keys & Relay Config
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if toggle_switch(ui, &mut self.cfg.use_relay, "Use Relay").changed() {
                            let on = self.cfg.use_relay;
                            self.save_config(false);
                            self.notify(if on { "Relay ON" } else { "Direct API" });
                        }
                        help_badge(
                            ui,
                            "AI Cloud Relay",
                            "Optional Cloudflare Relay routing (default OFF — enter your own API key below for direct requests).",
                            "Turn ON only if using a custom Cloudflare Worker relay URL.",
                            None,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Test Relay").size(9.5).color(theme::TEXT_MUTED),
                                    )
                                    .fill(theme::BTN),
                                )
                                .clicked()
                            {
                                self.save_config(false);
                                self.set_status("testing relay...", theme::TEXT_MUTED);
                                check_relay_health(
                                    RELAY_URL.to_string(),
                                    self.cfg.resolve_relay_token(),
                                    self.api_tx.clone(),
                                );
                            }
                            let key_btn = if self.show_keys {
                                "Hide Keys"
                            } else {
                                "Show Keys"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(key_btn).size(9.5).color(theme::TEXT_MUTED),
                                    )
                                    .fill(theme::BTN),
                                )
                                .clicked()
                            {
                                self.show_keys = !self.show_keys;
                            }
                        });
                    });

                    let password = !self.show_keys;
                    for (lbl, buf) in [
                        ("DeepSeek Key", &mut self.cfg.deepseek_api_key),
                        ("Groq Key", &mut self.cfg.groq_api_key),
                        ("NVIDIA Key", &mut self.cfg.nvidia_api_key),
                        ("OpenRouter Key", &mut self.cfg.openrouter_api_key),
                    ] {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [92.0, 20.0],
                                egui::Label::new(
                                    RichText::new(lbl).size(9.5).color(theme::TEXT_MUTED),
                                ),
                            );
                            ui.add(
                                TextEdit::singleline(buf)
                                    .password(password)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Enter your own API key...")
                                    .font(egui::FontId::proportional(9.5)),
                            );
                        });
                    }

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Max Tokens:").size(9.5).color(theme::TEXT_DIM));
                        if ui
                            .add(
                                TextEdit::singleline(&mut self.max_tokens_str)
                                    .desired_width(50.0)
                                    .font(egui::FontId::proportional(9.5)),
                            )
                            .changed()
                        {
                            if let Ok(v) = self.max_tokens_str.trim().parse::<i32>() {
                                self.cfg.max_tokens = v;
                            }
                        }
                        help_badge(
                            ui,
                            "Max Output Tokens",
                            "Limits how long each AI response can be (default 1000 tokens).",
                            "Raise to 2000–4000 if longer answers or Thinking models ever get cut off.",
                            None,
                        );
                        ui.add_space(6.0);
                        ui.label(RichText::new("Max Image:").size(9.5).color(theme::TEXT_DIM));
                        let cur_dim = format!("{}px", self.cfg.image_max_dim);
                        egui::ComboBox::from_id_salt("img_max_dim_combo")
                            .selected_text(RichText::new(&cur_dim).size(9.5).color(theme::TEXT_PRIMARY))
                            .width(72.0)
                            .show_ui(ui, |ui| {
                                for d in [1024, 1280, 1600, 1920] {
                                    let lbl = format!("{d}px");
                                    if ui
                                        .selectable_label(self.cfg.image_max_dim == d, &lbl)
                                        .clicked()
                                    {
                                        self.cfg.image_max_dim = d;
                                    }
                                }
                            });
                        help_badge(
                            ui,
                            "Max Image Resolution",
                            "Resizes large screen captures to this max edge before sending (1280px is fastest).",
                            "Pick 1600px or 1920px only if tiny text looks blurry to the AI.",
                            None,
                        );
                    });
                });

                // 3) Discreet Extras
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Window Title:").size(9.5).color(theme::TEXT_MUTED));
                        let cur_title = self.cfg.stealth.window_title.clone();
                        egui::ComboBox::from_id_salt("discreet_title_combo")
                            .selected_text(
                                RichText::new(&cur_title).size(9.5).color(theme::TEXT_PRIMARY),
                            )
                            .width(136.0)
                            .show_ui(ui, |ui| {
                                for t in DISCREET_TITLES {
                                    if ui.selectable_label(cur_title == *t, *t).clicked() {
                                        self.cfg.stealth.window_title = (*t).to_string();
                                        self.runtime_title = pick_runtime_title(t);
                                        set_window_title(self.root_hwnd, &self.runtime_title);
                                        self.tray.update_tooltip(&self.runtime_title);
                                        self.save_config(false);
                                    }
                                }
                            });
                        help_badge(
                            ui,
                            "Discreet Window Title",
                            "Sets the window and Task Manager name to neutral Windows-like utility titles.",
                            "Keep 'Auto (Random)' to pick a fresh neutral name each launch, or choose a fixed one.",
                            None,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Config Folder")
                                            .size(9.5)
                                            .color(theme::TEXT_MUTED),
                                    )
                                    .fill(theme::BTN),
                                )
                                .clicked()
                            {
                                if let Some(parent) = self.config_store.path.parent() {
                                    open_folder_in_explorer(parent);
                                }
                            }
                        });
                    });

                    if toggle_switch(
                        ui,
                        &mut self.cfg.stealth.clear_clipboard_on_panic,
                        "Clear clipboard on Panic",
                    )
                    .changed()
                    {
                        self.save_config(false);
                    }
                });

                // 4) Compact Read-Only Debug Console
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Log · {}", self.footer_status))
                                .size(9.5)
                                .strong()
                                .color(self.footer_status_color),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Clear").size(9.0).color(theme::TEXT_MUTED),
                                    )
                                    .fill(theme::BTN),
                                )
                                .clicked()
                            {
                                self.debug_logs.clear();
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Copy").size(9.0).color(theme::TEXT_MUTED),
                                    )
                                    .fill(theme::BTN),
                                )
                                .clicked()
                            {
                                set_clipboard_text(&self.debug_logs.join("\n"));
                                self.notify("Logs copied");
                            }
                        });
                    });

                    let joined = self.debug_logs.join("\n");
                    egui::ScrollArea::vertical()
                        .id_salt("debug_log_scroll")
                        .max_height(115.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.add(
                                TextEdit::multiline(&mut joined.as_str())
                                    .desired_width(f32::INFINITY)
                                    .font(egui::FontId::monospace(9.0)),
                            );
                        });
                });
            });
    }
}

impl eframe::App for AntiXApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.win32_initialized {
            self.init_win32_chrome();
        }

        // Track if user is typing inside an AntiX input box
        let wants_kb = ctx.wants_keyboard_input();
        if let Ok(mut g) = self.hotkey_shared.write() {
            g.focused_in_input = wants_kb;
            g.root_hwnd = self.root_hwnd;
        }

        // Intercept close (X) & minimize -> hide to tray
        let close_req = ctx.input(|i| i.viewport().close_requested());
        if close_req && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray();
        }
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false))
            || is_window_minimized(self.root_hwnd);
        if minimized && !self.is_hidden {
            self.hide_to_tray();
        }

        self.drain_events(ctx);

        // Top Navigation Bar
        egui::TopBottomPanel::top("nav_bar")
            .exact_height(30.0)
            .frame(egui::Frame::new().fill(theme::BG_NAV).inner_margin(Margin::symmetric(6, 4)))
            .show(ctx, |ui| {
                ui.columns(6, |cols| {
                    let tabs = [
                        (ActiveTab::Home, "Home"),
                        (ActiveTab::Chat, "Chat"),
                        (ActiveTab::Prompts, "Prompts"),
                        (ActiveTab::Type, "Type"),
                        (ActiveTab::History, "History"),
                        (ActiveTab::System, "System"),
                    ];
                    for (idx, (tab, label)) in tabs.iter().enumerate() {
                        let sel = self.active_tab == *tab;
                        let btn = egui::Button::new(
                            RichText::new(*label)
                                .size(10.0)
                                .strong()
                                .color(if sel { theme::TEXT_PRIMARY } else { theme::TEXT_MUTED }),
                        )
                        .fill(if sel { theme::BTN_ACTIVE } else { theme::BG_NAV })
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(cols[idx].available_width(), 22.0));
                        if cols[idx].add(btn).clicked() {
                            self.active_tab = *tab;
                        }
                    }
                });
            });

        // Bottom Quiet Status / Action Bar
        egui::TopBottomPanel::bottom("footer_bar")
            .exact_height(32.0)
            .frame(egui::Frame::new().fill(theme::BG_NAV).inner_margin(Margin::symmetric(10, 6)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&self.footer_status)
                            .size(10.0)
                            .color(self.footer_status_color),
                    );
                    let badge = if self.cfg.stealth.capture_protection {
                        "· shielded"
                    } else {
                        "· exposed"
                    };
                    ui.label(RichText::new(badge).size(9.5).color(theme::TEXT_DIM));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Panic")
                                        .size(9.5)
                                        .strong()
                                        .color(theme::TEXT_DANGER),
                                )
                                .fill(theme::BTN_DANGER),
                            )
                            .clicked()
                        {
                            self.quit_app(true, ctx);
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Save")
                                        .size(9.5)
                                        .strong()
                                        .color(theme::TEXT_PRIMARY),
                                )
                                .fill(theme::BTN_ACTIVE),
                            )
                            .clicked()
                        {
                            self.save_config(true);
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Hide").size(9.5).color(theme::TEXT_MUTED),
                                )
                                .fill(theme::BTN),
                            )
                            .clicked()
                        {
                            self.hide_to_tray();
                        }
                    });
                });
            });

        // Central Tab Content
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG_ROOT).inner_margin(Margin::symmetric(10, 6)))
            .show(ctx, |ui| match self.active_tab {
                ActiveTab::Home => self.render_home_tab(ui),
                ActiveTab::Chat => self.render_chat_tab(ui),
                ActiveTab::Prompts => self.render_prompts_tab(ui),
                ActiveTab::Type => self.render_type_tab(ui),
                ActiveTab::History => self.render_history_tab(ui),
                ActiveTab::System => self.render_system_tab(ui),
            });

        if self.last_heartbeat.elapsed() >= Duration::from_millis(120) {
            self.last_heartbeat = Instant::now();
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.exiting = true;
        self.hotkey_stop.store(true, Ordering::Release);
        self.autowrite.stop(true);
        self.hud.send(HudCommand::Shutdown);
        self.toasts.send(ToastCommand::Shutdown);
        self.tray.stop();
        if let Some(mut m) = self.instance_mutex.take() {
            m.release();
        }
    }
}
