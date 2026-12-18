//! Thread-safe configuration persistence, portable path resolution, and sanitization.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::constants::{
    embedded_api_key, find_model_by_label, DEFAULT_MODEL_LABEL, DEFAULT_PROMPT, RELAY_URL,
    UNIFIED_MODELS,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RegionConfig {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Default for RegionConfig {
    fn default() -> Self {
        Self {
            left: 200,
            top: 200,
            width: 800,
            height: 600,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct KeybindsConfig {
    pub capture_key: String,
    pub retry_key: String,
    pub toggle_settings_key: String,
    pub hide_all_key: String,
    pub pause_autowrite_key: String,
    pub clip_autowrite_key: String,
    pub clickthrough_key: String,
    pub panic_key: String,
}

impl Default for KeybindsConfig {
    fn default() -> Self {
        Self {
            capture_key: "insert".to_string(),
            retry_key: "f4".to_string(),
            toggle_settings_key: "f9".to_string(),
            hide_all_key: "f10".to_string(),
            pause_autowrite_key: "f7".to_string(),
            clip_autowrite_key: "f6".to_string(),
            clickthrough_key: "f2".to_string(),
            panic_key: "f8".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StealthConfig {
    pub hud_opacity: f32,
    pub window_opacity: f32,
    pub auto_hide_seconds: i32,
    pub hud_x: i32,
    pub hud_y: i32,
    pub hud_font: String,
    pub hud_font_size: i32,
    pub hud_ink: String,
    pub hud_shadow: bool,
    pub capture_protection: bool,
    pub notifications_mode: String,
    pub show_preview: bool,
    pub hud_click_through: bool,
    pub window_title: String,
    pub clear_clipboard_on_panic: bool,
}

impl Default for StealthConfig {
    fn default() -> Self {
        Self {
            hud_opacity: 0.22,
            window_opacity: 0.88,
            auto_hide_seconds: 8,
            hud_x: 40,
            hud_y: 40,
            hud_font: "Roboto Medium".to_string(),
            hud_font_size: 14,
            hud_ink: "Silver".to_string(),
            hud_shadow: true,
            capture_protection: true,
            notifications_mode: "quiet".to_string(),
            show_preview: false,
            hud_click_through: false,
            window_title: "Auto (Random)".to_string(),
            clear_clipboard_on_panic: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AutoWriteConfig {
    pub min_wpm: i32,
    pub max_wpm: i32,
    pub countdown_seconds: i32,
    pub auto_click: bool,
    pub target_x: i32,
    pub target_y: i32,
    pub typo_sim: bool,
    pub human_cadence: bool,
}

impl Default for AutoWriteConfig {
    fn default() -> Self {
        Self {
            min_wpm: 120,
            max_wpm: 260,
            countdown_seconds: 5,
            auto_click: false,
            target_x: 500,
            target_y: 500,
            typo_sim: false,
            human_cadence: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AntiXConfig {
    pub selected_model_label: String,
    pub provider: String,
    pub use_relay: bool,
    pub relay_url: String,
    pub relay_token: String,
    pub deepseek_api_key: String,
    pub groq_api_key: String,
    pub nvidia_api_key: String,
    pub openrouter_api_key: String,
    pub api_key: String,
    pub thinking_mode: String,
    pub model: String,
    pub groq_model: String,
    pub nvidia_model: String,
    pub openrouter_model: String,
    pub max_tokens: i32,
    pub image_max_dim: i32,
    pub image_quality: i32,
    pub prompt: String,
    pub custom_prompts: BTreeMap<String, String>,
    pub region: RegionConfig,
    pub keybinds: KeybindsConfig,
    pub stealth: StealthConfig,
    pub autowrite: AutoWriteConfig,
}

impl Default for AntiXConfig {
    fn default() -> Self {
        Self {
            selected_model_label: DEFAULT_MODEL_LABEL.to_string(),
            provider: "deepseek".to_string(),
            use_relay: false,
            relay_url: RELAY_URL.to_string(),
            relay_token: String::new(),
            deepseek_api_key: String::new(),
            groq_api_key: String::new(),
            nvidia_api_key: String::new(),
            openrouter_api_key: String::new(),
            api_key: String::new(),
            thinking_mode: "non_thinking".to_string(),
            model: "deepseek-flash".to_string(),
            groq_model: "qwen/qwen3.8-27b".to_string(),
            nvidia_model: "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string(),
            openrouter_model: "anthropic/claude-opus-5.5".to_string(),
            max_tokens: 1000,
            image_max_dim: 1280,
            image_quality: 78,
            prompt: DEFAULT_PROMPT.to_string(),
            custom_prompts: BTreeMap::new(),
            region: RegionConfig::default(),
            keybinds: KeybindsConfig::default(),
            stealth: StealthConfig::default(),
            autowrite: AutoWriteConfig::default(),
        }
    }
}

impl AntiXConfig {
    pub fn sanitize(&mut self) {
        let label = self.selected_model_label.trim().to_string();
        if let Some(entry) = find_model_by_label(&label) {
            self.selected_model_label = entry.label.to_string();
            self.provider = entry.provider.to_string();
            self.thinking_mode = entry.thinking_mode.to_string();
            match entry.provider {
                "openrouter" => self.openrouter_model = entry.model_id.to_string(),
                "groq" => self.groq_model = entry.model_id.to_string(),
                "nvidia" => self.nvidia_model = entry.model_id.to_string(),
                _ => self.model = entry.model_id.to_string(),
            }
        } else {
            if !matches!(
                self.provider.as_str(),
                "deepseek" | "groq" | "nvidia" | "openrouter"
            ) {
                self.provider = "deepseek".to_string();
            }
            self.thinking_mode = if self.thinking_mode == "thinking" {
                "thinking".to_string()
            } else {
                "non_thinking".to_string()
            };
            self.selected_model_label = self.match_label_from_fields();
        }

        let r_url = self.relay_url.trim().to_string();
        self.relay_url = if r_url.starts_with("https://") || r_url.starts_with("http://") {
            r_url
        } else {
            RELAY_URL.to_string()
        };

        if self.model.trim().is_empty() {
            self.model = "deepseek-flash".to_string();
        } else {
            self.model = self.model.trim().to_string();
        }
        if self.groq_model.trim().is_empty() {
            self.groq_model = "qwen/qwen3.8-27b".to_string();
        } else {
            self.groq_model = self.groq_model.trim().to_string();
        }
        if self.nvidia_model.trim().is_empty() {
            self.nvidia_model = "nvidia/nemotron-3.5-super-vl-120b-a12b".to_string();
        } else {
            self.nvidia_model = self.nvidia_model.trim().to_string();
        }
        if self.openrouter_model.trim().is_empty() {
            self.openrouter_model = "anthropic/claude-opus-5.5".to_string();
        } else {
            self.openrouter_model = self.openrouter_model.trim().to_string();
        }

        self.max_tokens = self.max_tokens.clamp(200, 4096);
        self.image_max_dim = self.image_max_dim.clamp(640, 2560);
        self.image_quality = self.image_quality.clamp(40, 95);

        self.custom_prompts
            .retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());

        self.region.width = self.region.width.max(16);
        self.region.height = self.region.height.max(16);

        let def_kb = KeybindsConfig::default();
        Self::sanitize_key(&mut self.keybinds.capture_key, &def_kb.capture_key);
        Self::sanitize_key(&mut self.keybinds.retry_key, &def_kb.retry_key);
        Self::sanitize_key(&mut self.keybinds.toggle_settings_key, &def_kb.toggle_settings_key);
        Self::sanitize_key(&mut self.keybinds.hide_all_key, &def_kb.hide_all_key);
        Self::sanitize_key(&mut self.keybinds.pause_autowrite_key, &def_kb.pause_autowrite_key);
        Self::sanitize_key(&mut self.keybinds.clip_autowrite_key, &def_kb.clip_autowrite_key);
        Self::sanitize_key(&mut self.keybinds.clickthrough_key, &def_kb.clickthrough_key);
        Self::sanitize_key(&mut self.keybinds.panic_key, &def_kb.panic_key);

        let mode = self.stealth.notifications_mode.trim().to_ascii_lowercase();
        self.stealth.notifications_mode = match mode.as_str() {
            "quiet" | "standard" | "off" => mode,
            _ => "quiet".to_string(),
        };
        self.stealth.hud_opacity = (self.stealth.hud_opacity.clamp(0.04, 0.95) * 100.0).round() / 100.0;
        self.stealth.window_opacity = (self.stealth.window_opacity.clamp(0.35, 1.0) * 100.0).round() / 100.0;
        self.stealth.auto_hide_seconds = self.stealth.auto_hide_seconds.max(0);
        if self.stealth.hud_font.trim().is_empty() {
            self.stealth.hud_font = "Roboto Medium".to_string();
        } else {
            self.stealth.hud_font = self.stealth.hud_font.trim().to_string();
        }
        self.stealth.hud_font_size = self.stealth.hud_font_size.clamp(10, 24);
        let ink = self.stealth.hud_ink.trim();
        self.stealth.hud_ink = match ink {
            "Silver" | "White" | "Muted" | "Dark" => ink.to_string(),
            _ => "Silver".to_string(),
        };
        let title = self.stealth.window_title.trim();
        self.stealth.window_title = if title.is_empty() {
            "Notes".to_string()
        } else {
            title.chars().take(48).collect()
        };

        self.autowrite.min_wpm = self.autowrite.min_wpm.clamp(60, 350);
        self.autowrite.max_wpm = self.autowrite.max_wpm.clamp(self.autowrite.min_wpm, 350);
        self.autowrite.countdown_seconds = self.autowrite.countdown_seconds.clamp(0, 15);
    }

    fn sanitize_key(val: &mut String, fallback: &str) {
        let cleaned = val.trim().to_ascii_lowercase();
        if cleaned.is_empty() {
            *val = fallback.to_string();
        } else {
            *val = cleaned;
        }
    }

    fn match_label_from_fields(&self) -> String {
        match self.provider.as_str() {
            "openrouter" => {
                for m in UNIFIED_MODELS {
                    if m.provider == "openrouter" && m.model_id == self.openrouter_model {
                        return m.label.to_string();
                    }
                }
            }
            "groq" => {
                for m in UNIFIED_MODELS {
                    if m.provider == "groq"
                        && m.model_id == self.groq_model
                        && m.thinking_mode == self.thinking_mode
                    {
                        return m.label.to_string();
                    }
                }
            }
            "nvidia" => {
                for m in UNIFIED_MODELS {
                    if m.provider == "nvidia" && m.model_id == self.nvidia_model {
                        return m.label.to_string();
                    }
                }
            }
            _ => {
                for m in UNIFIED_MODELS {
                    if m.provider == "deepseek"
                        && m.model_id == self.model
                        && m.thinking_mode == self.thinking_mode
                    {
                        return m.label.to_string();
                    }
                }
            }
        }
        DEFAULT_MODEL_LABEL.to_string()
    }

    pub fn active_model_info(&self) -> (&'static str, String, &'static str) {
        match self.provider.as_str() {
            "openrouter" => ("openrouter", self.openrouter_model.clone(), "OpenRouter"),
            "groq" => ("groq", self.groq_model.clone(), "Groq"),
            "nvidia" => ("nvidia", self.nvidia_model.clone(), "NVIDIA NIM"),
            _ => ("deepseek", self.model.clone(), "DeepSeek"),
        }
    }

    pub fn resolve_api_key(&self, provider: &str, use_embedded: bool) -> String {
        let candidates: Vec<String> = match provider {
            "openrouter" => vec![
                self.openrouter_api_key.clone(),
                std::env::var("OPENROUTER_API_KEY").unwrap_or_default(),
                if self.provider == "openrouter" {
                    self.api_key.clone()
                } else {
                    String::new()
                },
            ],
            "groq" => vec![
                self.groq_api_key.clone(),
                std::env::var("GROQ_API_KEY").unwrap_or_default(),
                if self.provider == "groq" {
                    self.api_key.clone()
                } else {
                    String::new()
                },
            ],
            "nvidia" => vec![
                self.nvidia_api_key.clone(),
                std::env::var("NVIDIA_API_KEY").unwrap_or_default(),
                if self.provider == "nvidia" {
                    self.api_key.clone()
                } else {
                    String::new()
                },
            ],
            _ => vec![
                self.deepseek_api_key.clone(),
                std::env::var("DEEPSEEK_API_KEY").unwrap_or_default(),
                if self.provider == "deepseek" {
                    self.api_key.clone()
                } else {
                    String::new()
                },
            ],
        };

        for c in candidates {
            let trimmed = c.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        if use_embedded {
            embedded_api_key(provider).to_string()
        } else {
            String::new()
        }
    }

    pub fn resolve_relay_token(&self) -> String {
        let val = if !self.relay_token.trim().is_empty() {
            self.relay_token.clone()
        } else {
            std::env::var("ANTIX_RELAY_TOKEN").unwrap_or_default()
        };
        val.trim().to_string()
    }
}

fn is_dir_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".antix_write_test_{}", std::process::id()));
    if fs::write(&probe, b"1").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

fn candidate_app_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if !dirs.contains(&cwd) {
            dirs.push(cwd);
        }
    }
    dirs
}

pub fn get_documents_dir() -> PathBuf {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::SHGetFolderPathW;
        let mut buf = [0u16; 260];
        let hr = unsafe { SHGetFolderPathW(std::ptr::null_mut(), 5, std::ptr::null_mut(), 0, buf.as_mut_ptr()) };
        if hr == 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if len > 0 {
                return PathBuf::from(String::from_utf16_lossy(&buf[..len]));
            }
        }
    }
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("Documents")
}

pub fn resolve_default_config_path() -> PathBuf {
    for dir in candidate_app_dirs() {
        let portable = dir.join("antix_config.json");
        if portable.exists() && is_dir_writable(&dir) {
            return portable;
        }
    }

    let docs = get_documents_dir();
    let target_dir = if is_dir_writable(&docs) {
        docs
    } else {
        let local_app_data = std::env::var("LOCALAPPDATA")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_else(|_| ".".to_string());
        let d = PathBuf::from(local_app_data).join("AntiX");
        let _ = fs::create_dir_all(&d);
        d
    };

    let cfg_path = target_dir.join("antix_config.json");
    if !cfg_path.exists() {
        for dir in candidate_app_dirs() {
            let legacy = dir.join("antix_config.json");
            if legacy.exists() {
                if let Ok(contents) = fs::read_to_string(&legacy) {
                    let _ = fs::write(&cfg_path, contents);
                    break;
                }
            }
        }
    }
    cfg_path
}

#[derive(Clone)]
pub struct ConfigStore {
    pub path: PathBuf,
    inner: Arc<RwLock<AntiXConfig>>,
}

impl ConfigStore {
    pub fn new(path: Option<PathBuf>) -> Self {
        let path = path.unwrap_or_else(resolve_default_config_path);
        let cfg = Self::load_from_path(&path);
        Self {
            path,
            inner: Arc::new(RwLock::new(cfg)),
        }
    }

    fn load_from_path(path: &Path) -> AntiXConfig {
        if !path.exists() {
            let mut cfg = AntiXConfig::default();
            cfg.sanitize();
            let _ = Self::write_to_path(path, &cfg);
            return cfg;
        }

        let Ok(raw) = fs::read_to_string(path) else {
            let mut cfg = AntiXConfig::default();
            cfg.sanitize();
            return cfg;
        };

        let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
            let mut cfg = AntiXConfig::default();
            cfg.sanitize();
            return cfg;
        };

        // Handle legacy stealth.notifications_enabled -> notifications_mode migration
        if let Some(obj) = val.as_object_mut() {
            if let Some(st) = obj.get_mut("stealth").and_then(|v| v.as_object_mut()) {
                if !st.contains_key("notifications_mode") {
                    if let Some(enabled) = st.get("notifications_enabled").and_then(|b| b.as_bool()) {
                        st.insert(
                            "notifications_mode".to_string(),
                            Value::String(if enabled { "quiet" } else { "off" }.to_string()),
                        );
                    }
                }
            }
        }

        let mut cfg: AntiXConfig = serde_json::from_value(val).unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    fn write_to_path(path: &Path, cfg: &AntiXConfig) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(cfg)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, &json).is_ok() && fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
        fs::write(path, json)
    }

    pub fn snapshot(&self) -> AntiXConfig {
        self.inner.read().unwrap().clone()
    }

    pub fn update<F>(&self, f: F, save: bool)
    where
        F: FnOnce(&mut AntiXConfig),
    {
        let snapshot = {
            let mut guard = self.inner.write().unwrap();
            f(&mut guard);
            guard.sanitize();
            guard.clone()
        };
        if save {
            let _ = Self::write_to_path(&self.path, &snapshot);
        }
    }

    #[allow(dead_code)]
    pub fn save(&self) {
        let snapshot = {
            let mut guard = self.inner.write().unwrap();
            guard.sanitize();
            guard.clone()
        };
        let _ = Self::write_to_path(&self.path, &snapshot);
    }
}
