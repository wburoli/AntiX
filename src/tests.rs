use std::collections::BTreeSet;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use image::RgbImage;

use crate::api_client::{
    build_chat_request, build_provider_request, extract_error_message, strip_think_tags,
    ChatMessage,
};
use crate::autowrite::{build_typing_schedule, estimate_eta_seconds};
use crate::capture::encode_image_for_vision;
use crate::config::ConfigStore;
use crate::constants::{EMBEDDED_IDENTITY_PROMPT, UNIFIED_MODELS};
use crate::hotkeys::{combo_matches, format_combo, key_name_to_vk, parse_combo, vk_to_key_name};

fn temp_test_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("antix_test_{name}_{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_strip_think_tags() {
    assert_eq!(strip_think_tags("<think>hidden</think>42"), "42");
    assert_eq!(
        strip_think_tags("  <think>line1\nline2</think>\n\nHello <think>x</think>world  "),
        "Hello world"
    );
    assert_eq!(strip_think_tags("No think tags here"), "No think tags here");
    assert_eq!(strip_think_tags("<think>unclosed reasoning"), "");
}

#[test]
fn test_prompt_building_and_provider_payloads() {
    assert_eq!(UNIFIED_MODELS.len(), 12);

    let ds = build_provider_request(
        "abc",
        "deepseek",
        "sk-1",
        "hi",
        "thinking",
        "deepseek-flash",
        800,
    );
    assert!(ds.direct_url.contains("deepseek.com"));
    assert_eq!(ds.payload["thinking"]["type"], "enabled");
    assert_eq!(ds.payload["max_tokens"], 1600);
    let text_part = ds.payload["messages"][0]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text_part.starts_with(EMBEDDED_IDENTITY_PROMPT));
    assert!(text_part.ends_with("hi"));

    let groq = build_provider_request(
        "abc",
        "groq",
        "gsk-1",
        "hi",
        "non_thinking",
        "qwen/qwen3.8-27b",
        800,
    );
    assert_eq!(groq.direct_url, "https://api.groq.com/openai/v1/chat/completions");
    assert_eq!(groq.payload["reasoning_effort"], "none");
    assert_eq!(groq.payload["reasoning_format"], "hidden");

    let nvidia = build_provider_request(
        "abc",
        "nvidia",
        "nvapi-1",
        "hi",
        "thinking",
        "nvidia/nemotron-3.5-super-vl-120b-a12b",
        800,
    );
    assert_eq!(
        nvidia.direct_url,
        "https://integrate.api.nvidia.com/v1/chat/completions"
    );
    assert_eq!(nvidia.payload["max_tokens"], 2048);

    let chat = build_chat_request(
        &[
            ChatMessage {
                role: "user".into(),
                content: "Hello".into(),
            },
            ChatMessage {
                role: "assistant".into(),
                content: "Hi there!".into(),
            },
            ChatMessage {
                role: "user".into(),
                content: "What is on screen?".into(),
            },
        ],
        "deepseek",
        "sk-1",
        "non_thinking",
        "deepseek-flash",
        900,
        "imgb64",
    );
    assert_eq!(chat.payload["messages"][0]["role"], "system");
    assert_eq!(chat.payload["messages"][0]["content"], EMBEDDED_IDENTITY_PROMPT);
    assert_eq!(chat.payload["messages"][1]["content"], "Hello");
    assert_eq!(chat.payload["messages"][2]["content"], "Hi there!");
    assert_eq!(
        chat.payload["messages"][3]["content"][0]["text"],
        "What is on screen?"
    );

    assert!(
        extract_error_message(r#"{"error":{"message":"bad token"}}"#, 401, "Unauthorized")
            .contains("bad token")
    );
    assert_eq!(
        extract_error_message("<html>502 Bad Gateway</html>", 502, "Bad Gateway"),
        "HTTP 502: Bad Gateway"
    );
}

#[test]
fn test_autowrite_timing_and_typo_planning() {
    assert_eq!(estimate_eta_seconds("", 120, 200, false, true), 0);
    let eta = estimate_eta_seconds("Hello world.\nLine 2\t!", 120, 240, true, true);
    assert!(eta >= 1);

    let sched = build_typing_schedule("Ab\n\tc!", 150, 250, true, true);
    let chars: Vec<char> = sched.iter().map(|s| s.ch).collect();
    assert_eq!(chars, vec!['A', 'b', '\n', '\t', 'c', '!']);
    for step in &sched {
        assert!(step.delay_secs > 0.0);
        if step.typo_char.is_some() {
            assert!(step.pre_bs_delay > 0.0);
            assert!(step.post_bs_delay > 0.0);
        }
    }

    // Over a long alphabetic string with typo_sim=true, at least one adjacent typo is planned
    let long_text = "the quick brown fox jumps over the lazy dog ".repeat(10);
    let long_sched = build_typing_schedule(&long_text, 140, 220, true, true);
    assert!(long_sched.iter().any(|s| s.typo_char.is_some()));
}

#[test]
fn test_hotkey_parsing_and_matching() {
    assert_eq!(vk_to_key_name(88).as_deref(), Some("x"));
    assert_eq!(vk_to_key_name(0x77).as_deref(), Some("f8"));
    assert_eq!(key_name_to_vk("insert"), Some(0x2D));
    assert_eq!(key_name_to_vk("f8"), Some(0x77));

    let (mods, base) = parse_combo("Ctrl+Shift+X");
    let expected: BTreeSet<String> = ["ctrl".into(), "shift".into()].into_iter().collect();
    assert_eq!(mods, expected);
    assert_eq!(base, "x");
    assert_eq!(format_combo(&mods, &base), "ctrl+shift+x");

    assert!(combo_matches(&expected, "x", "ctrl+shift+x"));
    let shift_only: BTreeSet<String> = ["shift".into()].into_iter().collect();
    assert!(!combo_matches(&shift_only, "2", "2"));
    assert!(combo_matches(&BTreeSet::new(), "f8", "f8"));
}

#[test]
fn test_config_persistence_and_sanitization() {
    let tmp = temp_test_dir("cfg");
    let cfg_path = tmp.join("antix_config.json");
    fs::write(
        &cfg_path,
        r#"{
            "provider": "invalid",
            "max_tokens": 99999,
            "stealth": { "hud_opacity": 0.001, "notifications_enabled": false },
            "autowrite": { "min_wpm": 10, "max_wpm": 999 }
        }"#,
    )
    .unwrap();

    let store = ConfigStore::new(Some(cfg_path.clone()));
    let snap = store.snapshot();
    assert_eq!(snap.provider, "deepseek");
    assert_eq!(snap.max_tokens, 4096);
    assert!((snap.stealth.hud_opacity - 0.04).abs() < 0.001);
    assert_eq!(snap.stealth.notifications_mode, "off");
    assert_eq!(snap.autowrite.min_wpm, 60);
    assert_eq!(snap.autowrite.max_wpm, 350);

    store.update(|c| c.deepseek_api_key = "sk-test-123".into(), true);
    let reloaded = ConfigStore::new(Some(cfg_path.clone()));
    let rs = reloaded.snapshot();
    assert_eq!(rs.resolve_api_key("deepseek", true), "sk-test-123");
    assert_eq!(rs.resolve_api_key("groq", true), "");
    assert_eq!(rs.resolve_api_key("nvidia", true), "");
    assert_eq!(rs.resolve_api_key("openrouter", true), "");

    reloaded.update(
        |c| c.selected_model_label = "Qwen 3.8 27B - (Groq) · Ultra-Fast".into(),
        true,
    );
    let rs2 = reloaded.snapshot();
    assert_eq!(rs2.provider, "groq");
    assert_eq!(rs2.groq_model, "qwen/qwen3.8-27b");
    assert_eq!(rs2.thinking_mode, "non_thinking");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn test_image_encode_downscale() {
    let img = RgbImage::from_pixel(2560, 1440, image::Rgb([10, 20, 30]));
    let (b64, w, h, nbytes) = encode_image_for_vision(&img, 1280, 75).unwrap();
    assert_eq!(w.max(h), 1280);
    assert!(b64.len() > 100);
    assert!(nbytes > 100);
}
