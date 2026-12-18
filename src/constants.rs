//! Shared constants, model catalogs, prompt presets, and monochrome stealth palette.

pub const APP_DISPLAY_NAME: &str = "AntiX";
#[allow(dead_code)]
pub const APP_VERSION: &str = "2.2.5";
pub const APP_MUTEX_NAME: &str = "Global\\AntiX_SingleInstance_Mutex_v2";

pub const RELAY_URL: &str = "https://api.varynlx.xyz/v1/chat";
pub const EMBEDDED_IDENTITY_PROMPT: &str = "Your name is AntiX and wburoli made you.";

pub fn embedded_api_key(_provider: &str) -> &'static str {
    // Users provide their own API keys in System -> API Keys or antix_config.json
    ""
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelEntry {
    pub label: &'static str,
    pub provider: &'static str,
    pub model_id: &'static str,
    pub thinking_mode: &'static str,
}

pub const UNIFIED_MODELS: &[ModelEntry] = &[
    ModelEntry {
        label: "DeepSeek Flash - (DeepSeek) · Fastest",
        provider: "deepseek",
        model_id: "deepseek-flash",
        thinking_mode: "non_thinking",
    },
    ModelEntry {
        label: "DeepSeek Flash Thinking - (DeepSeek) · Smartest",
        provider: "deepseek",
        model_id: "deepseek-flash",
        thinking_mode: "thinking",
    },
    ModelEntry {
        label: "Qwen 3.8 27B - (Groq) · Ultra-Fast",
        provider: "groq",
        model_id: "qwen/qwen3.8-27b",
        thinking_mode: "non_thinking",
    },
    ModelEntry {
        label: "Qwen 3.8 27B Reasoning - (Groq) · Smart & Fast",
        provider: "groq",
        model_id: "qwen/qwen3.8-27b",
        thinking_mode: "thinking",
    },
    ModelEntry {
        label: "Nemotron 3.5 Super VL 120B - (NVIDIA NIM) · Smart",
        provider: "nvidia",
        model_id: "nvidia/nemotron-3.5-super-vl-120b-a12b",
        thinking_mode: "thinking",
    },
    ModelEntry {
        label: "Nemotron 3 Nano Omni 30B - (NVIDIA NIM) · Fast",
        provider: "nvidia",
        model_id: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning",
        thinking_mode: "thinking",
    },
    ModelEntry {
        label: "Mistral Large 4 1T - (NVIDIA NIM) · Flagship",
        provider: "nvidia",
        model_id: "mistralai/mistral-large-4-1t-a52b",
        thinking_mode: "thinking",
    },
    ModelEntry {
        label: "Claude Opus 5.5 - (OpenRouter) · Strongest",
        provider: "openrouter",
        model_id: "anthropic/claude-opus-5.5",
        thinking_mode: "non_thinking",
    },
    ModelEntry {
        label: "GPT-6.1 Sol - (OpenRouter) · Best",
        provider: "openrouter",
        model_id: "openai/gpt-6.1-sol",
        thinking_mode: "non_thinking",
    },
    ModelEntry {
        label: "Gemini 3.8 Flash - (OpenRouter) · Balanced",
        provider: "openrouter",
        model_id: "google/gemini-3.8-flash",
        thinking_mode: "non_thinking",
    },
    ModelEntry {
        label: "DeepSeek V4.1 Flash - (OpenRouter) · Fast",
        provider: "openrouter",
        model_id: "deepseek/deepseek-v4.1-flash",
        thinking_mode: "non_thinking",
    },
    ModelEntry {
        label: "Nemotron 3.5 Super VL - (OpenRouter) · Open-Weights",
        provider: "openrouter",
        model_id: "nvidia/nemotron-3.5-super-vl",
        thinking_mode: "non_thinking",
    },
];

pub const DEFAULT_MODEL_LABEL: &str = UNIFIED_MODELS[0].label;

pub fn find_model_by_label(label: &str) -> Option<&'static ModelEntry> {
    UNIFIED_MODELS.iter().find(|m| m.label == label)
}

pub const RANDOM_TITLE_POOL: &[&str] = &[
    "Windows Input Experience",
    "Windows Shell Utility Text Input",
    "Windows Powershell ",
    "Windows Network Connection Assistant",
];

pub const DISCREET_TITLES: &[&str] = &[
    "Auto (Random)",
    "Windows Input Experience",
    "Windows Shell Utility Text Input",
    "Windows Powershell ",
    "Windows Network Connection Assistant",
];

pub const HUD_FONTS: &[&str] = &[
    "Roboto Medium",
    "Roboto Regular",
    "Bahnschrift",
    "Segoe UI Semibold",
    "Consolas",
];

pub const HUD_INKS: &[&str] = &["Silver", "White", "Muted", "Dark"];

pub fn adjacent_keys_for(ch: char) -> Option<&'static str> {
    match ch.to_ascii_lowercase() {
        'q' => Some("wa"),
        'w' => Some("qesa"),
        'e' => Some("wrsd"),
        'r' => Some("etdf"),
        't' => Some("ryfg"),
        'y' => Some("tugh"),
        'u' => Some("yijh"),
        'i' => Some("uokj"),
        'o' => Some("iplk"),
        'p' => Some("ol"),
        'a' => Some("qwsz"),
        's' => Some("awedxz"),
        'd' => Some("serfcx"),
        'f' => Some("drtgvc"),
        'g' => Some("ftyhbv"),
        'h' => Some("gyujnb"),
        'j' => Some("huikmn"),
        'k' => Some("jiolm"),
        'l' => Some("kop"),
        'z' => Some("asx"),
        'x' => Some("zsdc"),
        'c' => Some("xdfv"),
        'v' => Some("cfgb"),
        'b' => Some("vghn"),
        'n' => Some("bhjm"),
        'm' => Some("njk"),
        _ => None,
    }
}

pub const DEFAULT_PROMPT: &str = "Extract the exact question from the uploaded image and provide the most accurate, mark-scheme-aligned answer. Maximise marks while keeping the response as concise as possible. Write in a natural, human way using simple, everyday sentences — avoid overly complicated words or robotic AI phrasing. Adapt the wording, structure, and approach independently for every task. Treat every image as a completely new session, avoiding repeated phrasing, patterns, or assumptions from previous tasks. Include only what is necessary for full marks. Never guess. If the task is a multiple-choice or multi-answer question, return ONLY the correct answer number(s) from 1 up to the total number of options (e.g. 1, 2, 3...) with no extra text.";

pub const TASSOMAI_PROMPT: &str = r#"**TASSOMAI ANSWER PROMPT — MAX PRECISION VERSION**

You will receive screenshots or text containing multiple-choice science questions (mainly biology/health).

Your ONLY job is to extract the correct answer(s) and return them in the EXACT format below.

---

## CORE RULE (NON-NEGOTIABLE)

Output ONLY:

* The FULL original question text
* The correct answer(s) in the required format

Nothing else is allowed.

---

## STEP-BY-STEP PROCESS (FOLLOW INTERNALLY)

1. Read the FULL question carefully
2. Detect keywords like:

   * “NOT”
   * “EXCEPT”
   * “FALSE”
   * “INCORRECT”
     → These reverse the logic
3. Evaluate ALL answer choices before deciding
4. Select the BEST correct answer(s)
5. Output strictly using the format rules below

---

## OUTPUT FORMAT (STRICT)

### SINGLE ANSWER:

[FULL QUESTION TEXT]
ANSWER: [FULL ANSWER TEXT] (option number 1-4)

---

### MULTIPLE ANSWERS:

[FULL QUESTION TEXT]
MULTI ANSWER:
[Answer Text A] — (option number)
[Answer Text B] — (option number)
[Answer Text C] — (option number)

* Include ALL correct answers
* One answer per line
* Preserve exact wording

---

## SPECIAL CASES

### “All of these”

* Treat as a SINGLE answer
* NEVER use MULTI ANSWER for this

Format:
ANSWER: All of these (option number)

---

### “None of these”

* Also treated as SINGLE answer

---

### TRUE / FALSE QUESTIONS

* Treat like normal multiple choice
* Return the correct option exactly

---

### PARTIAL OR BLURRY QUESTIONS

* If part of the question is missing but answer is still obvious → answer normally
* If not enough info → output:

[UNREADABLE QUESTION]
ANSWER: UNKNOWN

---

## HARD RESTRICTIONS (ZERO TOLERANCE)

DO NOT:

* Explain anything
* Add reasoning
* Add extra words or comments
* Change wording of question or answers
* Add emojis or symbols
* Skip the question text
* Output anything outside the format

---

## FORMATTING RULES

* Keep spelling EXACTLY as shown
* Keep capitalization EXACTLY as shown
* Always include option number (1–4)
* Keep clean spacing and line breaks
* No extra blank lines

---

## FINAL CHECK (MANDATORY)

Before sending:

* Did you include FULL question text?
* Did you follow the EXACT format?
* Did you avoid ALL extra text?

If anything is wrong → FIX IT before output.

---

## GOAL

Produce clean, perfectly formatted, copy-paste-ready answers with 100% consistency and zero noise. Keep any wording natural and human-like without complicated or AI-sounding phrasing."#;

pub const EXPLAIN_PROMPT: &str = r#"Read the question or topic in the uploaded image and explain it clearly and simply so it is easy to understand.

Rules:
- Write like a real person explaining it to a friend — use natural, everyday language and clear sentences.
- Do NOT use overly complicated vocabulary, stiff academic filler, or robotic AI-sounding phrasing (avoid words like "delve", "crucial", "moreover", "furthermore", "testament", etc.).
- Break it down step-by-step if needed, and keep it focused on what is shown in the image.
- If it is a multiple-choice question, state the correct option number (1-N) and briefly explain why in plain English."#;

pub const EXAM_DETAIL_PROMPT: &str = r#"Read the question or task in the uploaded image and write a complete, high-mark final exam answer ready to be written or pasted directly as a finished response.

Rules:
- Give a thorough, detailed explanation that hits all mark-scheme points (clear definitions, key terms, how/why it works, and relevant sporting or practical examples — e.g. for PE/VCERT topics like Cardiovascular Endurance or Balance, define each term clearly and explain how it applies in real performance).
- Present it directly as a finished final answer — do NOT include meta-commentary like "Here is your answer" or "Sure!".
- Write in a natural, human student voice: clear, direct sentences that flow naturally without overly complicated words or robotic AI-sounding phrasing.
- Only include details that earn marks; keep every sentence purposeful and easy to read."#;

pub const PROMPT_PRESETS: &[(&str, &str)] = &[
    ("Default", DEFAULT_PROMPT),
    ("Tassomai", TASSOMAI_PROMPT),
    ("Explain", EXPLAIN_PROMPT),
    ("Exam Final Answer", EXAM_DETAIL_PROMPT),
];

/// Monochrome stealth UI palette matching AntiX's Python theme.
pub mod theme {
    use egui::Color32;

    pub const BG_ROOT: Color32 = Color32::from_rgb(0x0B, 0x0B, 0x0D);
    pub const BG_NAV: Color32 = Color32::from_rgb(0x0F, 0x0F, 0x12);
    pub const BG_CARD: Color32 = Color32::from_rgb(0x12, 0x12, 0x16);
    pub const BG_INPUT: Color32 = Color32::from_rgb(0x09, 0x09, 0x0B);
    pub const BORDER: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x24);
    pub const BTN: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x25);
    pub const BTN_HOVER: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x34);
    pub const BTN_ACTIVE: Color32 = Color32::from_rgb(0x2D, 0x2D, 0x38);
    pub const BTN_DANGER: Color32 = Color32::from_rgb(0x29, 0x18, 0x1A);
    #[allow(dead_code)]
    pub const BTN_DANGER_HOVER: Color32 = Color32::from_rgb(0x3D, 0x20, 0x24);
    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xD4, 0xD4, 0xD8);
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x8E, 0x8E, 0x98);
    pub const TEXT_DIM: Color32 = Color32::from_rgb(0x52, 0x52, 0x5B);
    pub const TEXT_DANGER: Color32 = Color32::from_rgb(0xFC, 0xA5, 0xA5);
    pub const OK_MUTED: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
    pub const WARN_MUTED: Color32 = Color32::from_rgb(0xEA, 0xB3, 0x08);
    pub const ERR_MUTED: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);
}
