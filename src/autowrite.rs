//! Human-paced Win32 SendInput AutoWrite engine with ETA, typo simulation, and pause/stop.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rand::Rng;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, VK_BACK, VK_RETURN,
    VK_TAB,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;

use crate::config::AutoWriteConfig;
use crate::constants::adjacent_keys_for;

#[derive(Debug, Clone, PartialEq)]
pub struct TypingStep {
    pub ch: char,
    pub delay_secs: f64,
    pub typo_char: Option<char>,
    pub pre_bs_delay: f64,
    pub post_bs_delay: f64,
}

#[derive(Debug, Clone)]
pub enum AutoWriteEvent {
    Status {
        text: String,
        kind: StatusKind,
        update_footer: bool,
    },
    StateChange {
        running: bool,
        paused: bool,
    },
    Log {
        tag: String,
        msg: String,
    },
    Notify(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum StatusKind {
    Normal,
    Ok,
    Warn,
    Error,
}

/// Estimate typing duration in seconds using analytical expected delays.
pub fn estimate_eta_seconds(
    text: &str,
    min_wpm: i32,
    max_wpm: i32,
    typo_sim: bool,
    human_cadence: bool,
) -> u32 {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.is_empty() {
        return 0;
    }
    let low = min_wpm.max(20) as f64;
    let high = (max_wpm as f64).max(low);
    let avg_char_delay = if high > low {
        12.0 * (high / low).ln() / (high - low)
    } else {
        12.0 / low
    };

    let mut total = 0.0;
    for ch in normalized.chars() {
        if ch == '\n' {
            total += 0.17;
        } else if ch == '\t' {
            total += 0.09;
        } else {
            total += avg_char_delay;
            if ch == ' ' {
                total += 0.025;
                if human_cadence {
                    total += 0.08 * 0.14;
                }
            } else if ".,!?;:".contains(ch) {
                total += if human_cadence { 0.12 } else { 0.04 };
            } else if human_cadence {
                total += 0.025 * 0.16;
            }
            if typo_sim && adjacent_keys_for(ch).is_some() {
                total += 0.035 * 0.195;
            }
        }
    }
    (total.round() as u32).max(1)
}

pub fn build_typing_schedule(
    text: &str,
    min_wpm: i32,
    max_wpm: i32,
    typo_sim: bool,
    human_cadence: bool,
) -> Vec<TypingStep> {
    let low = min_wpm.max(20) as f64;
    let high = (max_wpm as f64).max(low);
    let mut rng = rand::thread_rng();
    let mut schedule = Vec::with_capacity(text.len());

    for ch in text.chars() {
        if ch == '\n' {
            schedule.push(TypingStep {
                ch,
                delay_secs: rng.gen_range(0.10..=0.24),
                typo_char: None,
                pre_bs_delay: 0.0,
                post_bs_delay: 0.0,
            });
            continue;
        }
        if ch == '\t' {
            schedule.push(TypingStep {
                ch,
                delay_secs: rng.gen_range(0.06..=0.12),
                typo_char: None,
                pre_bs_delay: 0.0,
                post_bs_delay: 0.0,
            });
            continue;
        }

        let wpm = if (high - low).abs() < f64::EPSILON {
            low
        } else {
            rng.gen_range(low..=high)
        };
        let mut delay = 12.0 / wpm;
        if ch == ' ' {
            delay += rng.gen_range(0.01..=0.04);
            if human_cadence && rng.gen::<f64>() < 0.08 {
                delay += rng.gen_range(0.08..=0.20);
            }
        } else if ".,!?;:".contains(ch) {
            delay += if human_cadence {
                rng.gen_range(0.06..=0.18)
            } else {
                rng.gen_range(0.02..=0.06)
            };
        } else if human_cadence && rng.gen::<f64>() < 0.025 {
            delay += rng.gen_range(0.10..=0.22);
        }

        let mut typo_char = None;
        let mut t1 = 0.0;
        let mut t2 = 0.0;
        if typo_sim {
            if let Some(adj_str) = adjacent_keys_for(ch) {
                if rng.gen::<f64>() < 0.035 {
                    let idx = rng.gen_range(0..adj_str.len());
                    if let Some(adj) = adj_str.chars().nth(idx) {
                        let c = if ch.is_uppercase() {
                            adj.to_ascii_uppercase()
                        } else {
                            adj
                        };
                        typo_char = Some(c);
                        t1 = rng.gen_range(0.07..=0.15);
                        t2 = rng.gen_range(0.05..=0.12);
                    }
                }
            }
        }

        schedule.push(TypingStep {
            ch,
            delay_secs: delay,
            typo_char,
            pre_bs_delay: t1,
            post_bs_delay: t2,
        });
    }

    schedule
}

fn send_vk(vk: u16) {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_unicode_char(ch: char) {
    let mut buf = [0u16; 2];
    let units = ch.encode_utf16(&mut buf);
    let mut inputs = Vec::with_capacity(units.len() * 2);
    for &u in units.iter() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: u,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: u,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_left_click_at(x: i32, y: i32) {
    unsafe {
        SetCursorPos(x, y);
        thread::sleep(Duration::from_millis(30));
        let inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTDOWN,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

struct RunControl {
    stop: AtomicBool,
    paused: Mutex<bool>,
    cv: Condvar,
}

impl RunControl {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            paused: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    fn wait_if_paused(&self) -> bool {
        let mut p = self.paused.lock().unwrap();
        while *p && !self.stop.load(Ordering::Acquire) {
            p = self.cv.wait(p).unwrap();
        }
        !self.stop.load(Ordering::Acquire)
    }

    fn sleep_interruptible(&self, secs: f64) -> bool {
        if secs <= 0.0 {
            return !self.stop.load(Ordering::Acquire);
        }
        let target = Instant::now() + Duration::from_secs_f64(secs);
        loop {
            if self.stop.load(Ordering::Acquire) {
                return false;
            }
            if !self.wait_if_paused() {
                return false;
            }
            let now = Instant::now();
            if now >= target {
                return true;
            }
            let rem = target.saturating_duration_since(now);
            let slice = rem.min(Duration::from_millis(25));
            thread::sleep(slice);
        }
    }
}

struct InnerState {
    running: bool,
    paused: bool,
    run_id: u64,
    ctrl: Option<Arc<RunControl>>,
}

#[derive(Clone)]
pub struct AutoWriteManager {
    inner: Arc<Mutex<InnerState>>,
    tx: Sender<AutoWriteEvent>,
    on_unpaused_running: Arc<AtomicBool>,
}

impl AutoWriteManager {
    pub fn new(tx: Sender<AutoWriteEvent>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(InnerState {
                running: false,
                paused: false,
                run_id: 0,
                ctrl: None,
            })),
            tx,
            on_unpaused_running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_running(&self) -> bool {
        self.inner.lock().unwrap().running
    }

    #[allow(dead_code)]
    pub fn is_paused(&self) -> bool {
        self.inner.lock().unwrap().paused
    }

    #[allow(dead_code)]
    pub fn is_running_unpaused(&self) -> bool {
        self.on_unpaused_running.load(Ordering::Relaxed)
    }

    pub fn start(&self, text: &str, cfg: AutoWriteConfig) -> bool {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.trim().is_empty() {
            let _ = self.tx.send(AutoWriteEvent::Status {
                text: "Paste text first".to_string(),
                kind: StatusKind::Warn,
                update_footer: false,
            });
            return false;
        }

        let (run_id, ctrl) = {
            let mut guard = self.inner.lock().unwrap();
            if guard.running {
                return false;
            }
            guard.run_id += 1;
            let ctrl = Arc::new(RunControl::new());
            guard.running = true;
            guard.paused = false;
            guard.ctrl = Some(ctrl.clone());
            (guard.run_id, ctrl)
        };

        self.on_unpaused_running.store(true, Ordering::Relaxed);
        let countdown = cfg.countdown_seconds.max(0);
        let _ = self.tx.send(AutoWriteEvent::StateChange {
            running: true,
            paused: false,
        });
        let _ = self.tx.send(AutoWriteEvent::Log {
            tag: "AUTOWRITE".into(),
            msg: format!("Starting {countdown}s countdown ({} chars).", normalized.chars().count()),
        });
        if countdown > 0 {
            let _ = self
                .tx
                .send(AutoWriteEvent::Notify(format!("AutoWrite in {countdown}s")));
        }

        let manager = self.clone();
        thread::Builder::new()
            .name("antix-autowrite".into())
            .spawn(move || {
                manager.worker(run_id, normalized, cfg, ctrl);
            })
            .ok();

        true
    }

    pub fn toggle_pause(&self) {
        let paused_now = {
            let mut guard = self.inner.lock().unwrap();
            if !guard.running {
                return;
            }
            guard.paused = !guard.paused;
            let p = guard.paused;
            if let Some(ref ctrl) = guard.ctrl {
                *ctrl.paused.lock().unwrap() = p;
                ctrl.cv.notify_all();
            }
            p
        };

        self.on_unpaused_running.store(!paused_now, Ordering::Relaxed);
        let _ = self.tx.send(AutoWriteEvent::StateChange {
            running: true,
            paused: paused_now,
        });
        if paused_now {
            let _ = self.tx.send(AutoWriteEvent::Status {
                text: "Paused".into(),
                kind: StatusKind::Warn,
                update_footer: true,
            });
            let _ = self.tx.send(AutoWriteEvent::Notify("AutoWrite paused".into()));
            let _ = self.tx.send(AutoWriteEvent::Log {
                tag: "AUTOWRITE".into(),
                msg: "Paused.".into(),
            });
        } else {
            let _ = self.tx.send(AutoWriteEvent::Status {
                text: "Resuming...".into(),
                kind: StatusKind::Ok,
                update_footer: true,
            });
            let _ = self.tx.send(AutoWriteEvent::Notify("AutoWrite resumed".into()));
            let _ = self.tx.send(AutoWriteEvent::Log {
                tag: "AUTOWRITE".into(),
                msg: "Resumed.".into(),
            });
        }
    }

    pub fn stop(&self, silent: bool) {
        let was_running = {
            let mut guard = self.inner.lock().unwrap();
            if !guard.running {
                return;
            }
            guard.running = false;
            guard.paused = false;
            if let Some(ref ctrl) = guard.ctrl {
                ctrl.stop.store(true, Ordering::Release);
                *ctrl.paused.lock().unwrap() = false;
                ctrl.cv.notify_all();
            }
            guard.ctrl = None;
            true
        };

        if was_running {
            self.on_unpaused_running.store(false, Ordering::Relaxed);
            let _ = self.tx.send(AutoWriteEvent::StateChange {
                running: false,
                paused: false,
            });
            if !silent {
                let _ = self.tx.send(AutoWriteEvent::Status {
                    text: "Stopped".into(),
                    kind: StatusKind::Error,
                    update_footer: true,
                });
                let _ = self.tx.send(AutoWriteEvent::Notify("AutoWrite stopped".into()));
                let _ = self.tx.send(AutoWriteEvent::Log {
                    tag: "AUTOWRITE".into(),
                    msg: "Stop requested.".into(),
                });
            }
        }
    }

    fn finish_run(&self, run_id: u64) {
        let mut guard = self.inner.lock().unwrap();
        if guard.run_id == run_id {
            guard.running = false;
            guard.paused = false;
            guard.ctrl = None;
            self.on_unpaused_running.store(false, Ordering::Relaxed);
            drop(guard);
            let _ = self.tx.send(AutoWriteEvent::StateChange {
                running: false,
                paused: false,
            });
        }
    }

    fn worker(&self, run_id: u64, text: String, cfg: AutoWriteConfig, ctrl: Arc<RunControl>) {
        let countdown = cfg.countdown_seconds.max(0);
        for sec in (1..=countdown).rev() {
            if ctrl.stop.load(Ordering::Acquire) {
                self.finish_run(run_id);
                return;
            }
            let _ = self.tx.send(AutoWriteEvent::Status {
                text: format!("Starting in {sec}s"),
                kind: StatusKind::Warn,
                update_footer: true,
            });
            if !ctrl.sleep_interruptible(1.0) {
                self.finish_run(run_id);
                return;
            }
        }

        if cfg.auto_click {
            if !ctrl.wait_if_paused() {
                self.finish_run(run_id);
                return;
            }
            send_left_click_at(cfg.target_x, cfg.target_y);
            if !ctrl.sleep_interruptible(0.08) {
                self.finish_run(run_id);
                return;
            }
        }

        let min_wpm = cfg.min_wpm.max(60);
        let max_wpm = cfg.max_wpm.max(min_wpm);
        let schedule = build_typing_schedule(&text, min_wpm, max_wpm, cfg.typo_sim, cfg.human_cadence);
        let mut remaining: f64 = schedule
            .iter()
            .map(|s| s.delay_secs + s.pre_bs_delay + s.post_bs_delay)
            .sum();
        let total_chars = schedule.len();
        let eta_sec = (remaining.round() as u32).max(1);

        let _ = self.tx.send(AutoWriteEvent::Status {
            text: format!("Typing 0/{total_chars} · {eta_sec}s"),
            kind: StatusKind::Ok,
            update_footer: true,
        });
        let _ = self.tx.send(AutoWriteEvent::Log {
            tag: "AUTOWRITE".into(),
            msg: format!("Typing started ({min_wpm}-{max_wpm} WPM, ETA {eta_sec}s)."),
        });
        let _ = self
            .tx
            .send(AutoWriteEvent::Notify(format!("AutoWrite started (~{eta_sec}s)")));

        let mut last_ui_update = Instant::now();
        for (idx, step) in schedule.iter().enumerate() {
            if !ctrl.wait_if_paused() {
                self.finish_run(run_id);
                return;
            }

            if let Some(typo_ch) = step.typo_char {
                send_unicode_char(typo_ch);
                if !ctrl.sleep_interruptible(step.pre_bs_delay) {
                    self.finish_run(run_id);
                    return;
                }
                send_vk(VK_BACK);
                if !ctrl.sleep_interruptible(step.post_bs_delay) {
                    self.finish_run(run_id);
                    return;
                }
            }

            match step.ch {
                '\n' => send_vk(VK_RETURN),
                '\t' => send_vk(VK_TAB),
                c => send_unicode_char(c),
            }

            if !ctrl.sleep_interruptible(step.delay_secs) {
                self.finish_run(run_id);
                return;
            }

            remaining = (remaining - (step.delay_secs + step.pre_bs_delay + step.post_bs_delay)).max(0.0);
            if last_ui_update.elapsed() >= Duration::from_millis(350) {
                last_ui_update = Instant::now();
                let rem_s = remaining.round() as u32;
                let _ = self.tx.send(AutoWriteEvent::Status {
                    text: format!("Typing {}/{total_chars} · {rem_s}s", idx + 1),
                    kind: StatusKind::Ok,
                    update_footer: true,
                });
            }
        }

        if !ctrl.stop.load(Ordering::Acquire) {
            let _ = self.tx.send(AutoWriteEvent::Status {
                text: "Done".into(),
                kind: StatusKind::Ok,
                update_footer: true,
            });
            let _ = self.tx.send(AutoWriteEvent::Log {
                tag: "AUTOWRITE".into(),
                msg: "Completed typing.".into(),
            });
            let _ = self.tx.send(AutoWriteEvent::Notify("AutoWrite finished".into()));
        }

        self.finish_run(run_id);
    }
}

static NEXT_RUN_DUMMY: AtomicU64 = AtomicU64::new(0);
#[allow(dead_code)]
fn _unused_marker() -> u64 {
    NEXT_RUN_DUMMY.load(Ordering::Relaxed)
}
