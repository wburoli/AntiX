//! Persistent keep-alive HTTPS client (ureq + rustls) for Cloudflare relay and direct OpenAI-compatible endpoints.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbImage;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::capture::encode_image_for_vision;
use crate::constants::{APP_DISPLAY_NAME, EMBEDDED_IDENTITY_PROMPT, RELAY_URL};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

static AGENT: OnceLock<ureq::Agent> = OnceLock::new();

fn http_agent() -> &'static ureq::Agent {
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(12))
            .timeout_read(Duration::from_secs(45))
            .timeout_write(Duration::from_secs(20))
            .user_agent(USER_AGENT)
            .build()
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub enum ApiEvent {
    RelayHealth {
        ok: bool,
        msg: String,
    },
    Sent {
        req_id: u64,
        is_chat: bool,
        provider_label: String,
        model: String,
        mode: String,
        provider: String,
    },
    Received {
        req_id: u64,
        is_chat: bool,
        provider_label: String,
        elapsed_ms: u64,
    },
    Done {
        req_id: u64,
        is_chat: bool,
        provider_label: String,
        model: String,
        text: String,
    },
    Error {
        req_id: u64,
        is_chat: bool,
        provider_label: String,
        msg: String,
    },
}

/// Remove all `<think>...</think>` blocks (multiline) and trim surrounding whitespace.
pub fn strip_think_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + "<think>".len()..];
        if let Some(end) = after_open.find("</think>") {
            rest = &after_open[end + "</think>".len()..];
        } else {
            // Unclosed <think> tag: drop trailing reasoning fragment
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

pub fn extract_error_message(raw: &str, status: u16, reason: &str) -> String {
    let text = raw.trim();
    if !text.is_empty() {
        if let Ok(parsed) = serde_json::from_str::<Value>(text) {
            if let Some(obj) = parsed.as_object() {
                if let Some(err) = obj.get("error") {
                    if let Some(msg) = err.get("message").and_then(|v| v.as_str()) {
                        return format!("HTTP {status}: {}", truncate_chars(msg, 180));
                    }
                    if let Some(s) = err.as_str() {
                        return format!("HTTP {status}: {}", truncate_chars(s, 180));
                    }
                    return format!("HTTP {status}: {}", truncate_chars(&err.to_string(), 180));
                }
                if let Some(msg) = obj.get("message").and_then(|v| v.as_str()) {
                    return format!("HTTP {status}: {}", truncate_chars(msg, 180));
                }
            }
        }
        if text.trim_start().starts_with('<') {
            let r = if reason.is_empty() {
                "Upstream returned HTML error page"
            } else {
                reason
            };
            return format!("HTTP {status}: {r}");
        }
        return format!("HTTP {status}: {}", truncate_chars(text, 180));
    }
    let r = if reason.is_empty() { "Request failed" } else { reason };
    format!("HTTP {status}: {r}")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub struct PreparedRequest {
    pub direct_url: String,
    pub direct_headers: Vec<(String, String)>,
    pub payload: Value,
}

pub fn assemble_provider_payload(
    messages: Value,
    provider: &str,
    api_key: &str,
    thinking_mode: &str,
    model: &str,
    max_tokens: i32,
) -> PreparedRequest {
    let use_thinking = thinking_mode == "thinking";
    let key = api_key.trim();

    match provider {
        "openrouter" => {
            let mut headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("HTTP-Referer".to_string(), "https://localhost".to_string()),
                ("X-Title".to_string(), APP_DISPLAY_NAME.to_string()),
            ];
            if !key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {key}")));
            }
            let m = if model.is_empty() {
                "anthropic/claude-opus-5.5"
            } else {
                model
            };
            PreparedRequest {
                direct_url: "https://openrouter.ai/api/v1/chat/completions".to_string(),
                direct_headers: headers,
                payload: json!({
                    "model": m,
                    "messages": messages,
                    "max_tokens": max_tokens.max(200),
                    "temperature": 0.2,
                }),
            }
        }
        "groq" => {
            let effective_max = if use_thinking {
                max_tokens.max(1600)
            } else {
                max_tokens.max(200)
            };
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {key}")));
            }
            let m = if model.is_empty() {
                "qwen/qwen3.8-27b"
            } else {
                model
            };
            PreparedRequest {
                direct_url: "https://api.groq.com/openai/v1/chat/completions".to_string(),
                direct_headers: headers,
                payload: json!({
                    "model": m,
                    "messages": messages,
                    "max_tokens": effective_max,
                    "temperature": 0.2,
                    "reasoning_effort": if use_thinking { "medium" } else { "none" },
                    "reasoning_format": "hidden",
                }),
            }
        }
        "nvidia" => {
            let mut headers = vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Accept".to_string(), "application/json".to_string()),
            ];
            if !key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {key}")));
            }
            let m = if model.is_empty() {
                "nvidia/nemotron-3.5-super-vl-120b-a12b"
            } else {
                model
            };
            PreparedRequest {
                direct_url: "https://integrate.api.nvidia.com/v1/chat/completions".to_string(),
                direct_headers: headers,
                payload: json!({
                    "model": m,
                    "messages": messages,
                    "max_tokens": max_tokens.max(2048),
                    "temperature": 0.2,
                }),
            }
        }
        _ => {
            let effective_max = if use_thinking {
                max_tokens.max(1600)
            } else {
                max_tokens.max(200)
            };
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !key.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {key}")));
            }
            let m = if model.is_empty() {
                "deepseek-flash"
            } else {
                model
            };
            PreparedRequest {
                direct_url: "https://api.deepseek.com/chat/completions".to_string(),
                direct_headers: headers,
                payload: json!({
                    "model": m,
                    "messages": messages,
                    "thinking": {"type": if use_thinking { "enabled" } else { "disabled" }},
                    "max_tokens": effective_max,
                    "temperature": 0.2,
                }),
            }
        }
    }
}

pub fn build_provider_request(
    b64_jpeg: &str,
    provider: &str,
    api_key: &str,
    prompt: &str,
    thinking_mode: &str,
    model: &str,
    max_tokens: i32,
) -> PreparedRequest {
    let user_prompt = prompt.trim();
    let combined_prompt = if user_prompt.is_empty() {
        EMBEDDED_IDENTITY_PROMPT.to_string()
    } else {
        format!("{EMBEDDED_IDENTITY_PROMPT}\n\n{user_prompt}")
    };
    let messages = json!([
        {
            "role": "user",
            "content": [
                {"type": "text", "text": combined_prompt},
                {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{b64_jpeg}")}},
            ],
        }
    ]);
    assemble_provider_payload(messages, provider, api_key, thinking_mode, model, max_tokens)
}

pub fn build_chat_request(
    chat_messages: &[ChatMessage],
    provider: &str,
    api_key: &str,
    thinking_mode: &str,
    model: &str,
    max_tokens: i32,
    b64_jpeg: &str,
) -> PreparedRequest {
    let mut messages: Vec<Value> = vec![json!({
        "role": "system",
        "content": EMBEDDED_IDENTITY_PROMPT,
    })];

    for item in chat_messages {
        if item.role != "user" && item.role != "assistant" {
            continue;
        }
        let content = item.content.trim();
        if !content.is_empty() {
            messages.push(json!({
                "role": item.role,
                "content": content,
            }));
        }
    }

    if !b64_jpeg.is_empty() {
        let data_url = format!("data:image/jpeg;base64,{b64_jpeg}");
        let attach_to_last = messages.len() > 1
            && messages
                .last()
                .and_then(|m| m.get("role"))
                .and_then(|r| r.as_str())
                == Some("user");
        if attach_to_last {
            let text_part = messages
                .last()
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_str())
                .unwrap_or("Analyze this captured image.")
                .to_string();
            if let Some(last) = messages.last_mut() {
                *last = json!({
                    "role": "user",
                    "content": [
                        {"type": "text", "text": text_part},
                        {"type": "image_url", "image_url": {"url": data_url}},
                    ],
                });
            }
        } else {
            messages.push(json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": "Analyze this captured image."},
                    {"type": "image_url", "image_url": {"url": data_url}},
                ],
            }));
        }
    }

    assemble_provider_payload(
        Value::Array(messages),
        provider,
        api_key,
        thinking_mode,
        model,
        max_tokens,
    )
}

fn relay_health_url(relay_url: &str) -> String {
    let base = if relay_url.trim().is_empty() {
        RELAY_URL
    } else {
        relay_url.trim()
    };
    if let Some(scheme_idx) = base.find("://") {
        let after_scheme = &base[scheme_idx + 3..];
        let host = after_scheme.split('/').next().unwrap_or("api.varynlx.xyz");
        let scheme = &base[..scheme_idx];
        format!("{scheme}://{host}/health")
    } else {
        "https://api.varynlx.xyz/health".to_string()
    }
}

pub fn check_relay_health(relay_url: String, relay_token: String, tx: Sender<ApiEvent>) {
    thread::Builder::new()
        .name("antix-health".into())
        .spawn(move || {
            let url = relay_health_url(&relay_url);
            let mut req = http_agent().get(&url).timeout(Duration::from_secs(10));
            if !relay_token.trim().is_empty() {
                req = req.set("X-Relay-Token", relay_token.trim());
            }
            let t0 = Instant::now();
            match req.call() {
                Ok(resp) => {
                    let ms = t0.elapsed().as_millis();
                    let status = resp.status();
                    let raw = resp.into_string().unwrap_or_default();
                    if status == 200 {
                        let auth_val = serde_json::from_str::<Value>(&raw)
                            .ok()
                            .and_then(|v| v.get("relay_auth_required").cloned())
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "null".to_string());
                        let _ = tx.send(ApiEvent::RelayHealth {
                            ok: true,
                            msg: format!("Relay OK ({ms}ms) · auth={auth_val}"),
                        });
                    } else {
                        let _ = tx.send(ApiEvent::RelayHealth {
                            ok: false,
                            msg: extract_error_message(&raw, status, ""),
                        });
                    }
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let reason = resp.status_text().to_string();
                    let raw = resp.into_string().unwrap_or_default();
                    let _ = tx.send(ApiEvent::RelayHealth {
                        ok: false,
                        msg: extract_error_message(&raw, code, &reason),
                    });
                }
                Err(e) => {
                    let _ = tx.send(ApiEvent::RelayHealth {
                        ok: false,
                        msg: e.to_string(),
                    });
                }
            }
        })
        .ok();
}

fn post_json_sync(url: &str, headers: &[(String, String)], body: &Value, timeout_secs: u64) -> (u16, String, String) {
    let mut req = http_agent().post(url).timeout(Duration::from_secs(timeout_secs));
    for (k, v) in headers {
        req = req.set(k, v);
    }
    match req.send_json(body.clone()) {
        Ok(resp) => {
            let status = resp.status();
            let reason = resp.status_text().to_string();
            let raw = resp.into_string().unwrap_or_default();
            (status, reason, raw)
        }
        Err(ureq::Error::Status(code, resp)) => {
            let reason = resp.status_text().to_string();
            let raw = resp.into_string().unwrap_or_default();
            (code, reason, raw)
        }
        Err(e) => (503, e.to_string(), String::new()),
    }
}

pub struct CompletionParams {
    pub req_id: u64,
    pub is_chat: bool,
    pub provider: String,
    pub provider_label: String,
    pub api_key: String,
    pub thinking_mode: String,
    pub model: String,
    pub max_tokens: i32,
    pub use_relay: bool,
    pub relay_url: String,
    pub relay_token: String,
    pub image_max_dim: u32,
    pub image_quality: u8,
}

fn run_completion(
    params: CompletionParams,
    prepared_res: Result<PreparedRequest, String>,
    active_req_id: Arc<AtomicU64>,
    tx: Sender<ApiEvent>,
) {
    let is_cancelled = || active_req_id.load(Ordering::Acquire) != params.req_id;

    let key = params.api_key.trim().to_string();
    if !params.use_relay && key.is_empty() {
        let _ = tx.send(ApiEvent::Error {
            req_id: params.req_id,
            is_chat: params.is_chat,
            provider_label: params.provider_label.clone(),
            msg: format!(
                "No {} API key set. Add one in System -> API & Relay.",
                params.provider_label
            ),
        });
        return;
    }

    let prepared = match prepared_res {
        Ok(p) => p,
        Err(e) => {
            if !is_cancelled() {
                let _ = tx.send(ApiEvent::Error {
                    req_id: params.req_id,
                    is_chat: params.is_chat,
                    provider_label: params.provider_label,
                    msg: e,
                });
            }
            return;
        }
    };

    if is_cancelled() {
        return;
    }

    let t0 = Instant::now();
    let _ = tx.send(ApiEvent::Sent {
        req_id: params.req_id,
        is_chat: params.is_chat,
        provider_label: params.provider_label.clone(),
        model: params.model.clone(),
        mode: params.thinking_mode.clone(),
        provider: params.provider.clone(),
    });

    let (mut status, mut reason, mut raw) = if params.use_relay {
        let relay_body = json!({
            "provider": params.provider,
            "payload": prepared.payload,
        });
        let mut relay_headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        if !key.is_empty() {
            relay_headers.push(("Authorization".to_string(), format!("Bearer {key}")));
        }
        if !params.relay_token.trim().is_empty() {
            relay_headers.push((
                "X-Relay-Token".to_string(),
                params.relay_token.trim().to_string(),
            ));
        }
        let target_relay = if params.relay_url.trim().is_empty() {
            RELAY_URL
        } else {
            params.relay_url.trim()
        };
        let (st, rsn, rw) = post_json_sync(target_relay, &relay_headers, &relay_body, 40);
        if is_cancelled() {
            return;
        }
        let relay_unsupported = st == 400 && rw.to_ascii_lowercase().contains("invalid provider");
        if (matches!(st, 404 | 502 | 503 | 504) || st >= 500 || relay_unsupported) && !key.is_empty()
        {
            post_json_sync(
                &prepared.direct_url,
                &prepared.direct_headers,
                &prepared.payload,
                45,
            )
        } else {
            (st, rsn, rw)
        }
    } else {
        post_json_sync(
            &prepared.direct_url,
            &prepared.direct_headers,
            &prepared.payload,
            45,
        )
    };

    if is_cancelled() {
        return;
    }

    let elapsed_ms = t0.elapsed().as_millis() as u64;
    if status >= 400 {
        let _ = tx.send(ApiEvent::Error {
            req_id: params.req_id,
            is_chat: params.is_chat,
            provider_label: params.provider_label,
            msg: extract_error_message(&raw, status, &reason),
        });
        return;
    }

    let _ = tx.send(ApiEvent::Received {
        req_id: params.req_id,
        is_chat: params.is_chat,
        provider_label: params.provider_label.clone(),
        elapsed_ms,
    });

    let body: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            let _ = tx.send(ApiEvent::Error {
                req_id: params.req_id,
                is_chat: params.is_chat,
                provider_label: params.provider_label,
                msg: format!("Invalid JSON response: {e}"),
            });
            return;
        }
    };

    if body.get("error").is_some()
        && body
            .get("choices")
            .and_then(|c| c.as_array())
            .map(|a| a.is_empty())
            .unwrap_or(true)
    {
        if status == 0 {
            status = 200;
        }
        if reason.is_empty() {
            reason = "API Error".to_string();
        }
        let _ = tx.send(ApiEvent::Error {
            req_id: params.req_id,
            is_chat: params.is_chat,
            provider_label: params.provider_label,
            msg: extract_error_message(&raw, status, &reason),
        });
        return;
    }

    let Some(first_choice) = body
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
    else {
        let _ = tx.send(ApiEvent::Error {
            req_id: params.req_id,
            is_chat: params.is_chat,
            provider_label: params.provider_label,
            msg: "Empty choices in API response.".to_string(),
        });
        return;
    };

    let msg_obj = first_choice.get("message");
    let raw_content = msg_obj
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let mut text = strip_think_tags(raw_content);
    if text.is_empty() {
        let fallback = msg_obj
            .and_then(|m| m.get("reasoning_content").or_else(|| m.get("reasoning")))
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .trim();
        text = fallback.to_string();
    }
    if text.is_empty() {
        text = "(Empty response)".to_string();
    }

    // Clear large intermediate raw buffer explicitly
    raw.clear();
    let _ = tx.send(ApiEvent::Done {
        req_id: params.req_id,
        is_chat: params.is_chat,
        provider_label: params.provider_label,
        model: params.model,
        text,
    });
}

pub fn query_vision_api(
    image: RgbImage,
    prompt: String,
    params: CompletionParams,
    active_req_id: Arc<AtomicU64>,
    tx: Sender<ApiEvent>,
) {
    thread::Builder::new()
        .name("antix-vision".into())
        .spawn(move || {
            let prepared = encode_image_for_vision(
                &image,
                params.image_max_dim,
                params.image_quality,
            )
            .map(|(b64, _w, _h, _n)| {
                build_provider_request(
                    &b64,
                    &params.provider,
                    &params.api_key,
                    &prompt,
                    &params.thinking_mode,
                    &params.model,
                    params.max_tokens,
                )
            });
            run_completion(params, prepared, active_req_id, tx);
        })
        .ok();
}

pub fn query_chat_api(
    chat_messages: Vec<ChatMessage>,
    image: Option<RgbImage>,
    params: CompletionParams,
    active_req_id: Arc<AtomicU64>,
    tx: Sender<ApiEvent>,
) {
    thread::Builder::new()
        .name("antix-chat".into())
        .spawn(move || {
            let prepared = match image {
                Some(ref img) => encode_image_for_vision(
                    img,
                    params.image_max_dim,
                    params.image_quality,
                )
                .map(|(b64, _w, _h, _n)| b64),
                None => Ok(String::new()),
            }
            .map(|b64| {
                build_chat_request(
                    &chat_messages,
                    &params.provider,
                    &params.api_key,
                    &params.thinking_mode,
                    &params.model,
                    params.max_tokens,
                    &b64,
                )
            });
            run_completion(params, prepared, active_req_id, tx);
        })
        .ok();
}
