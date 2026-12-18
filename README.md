# 🕶️ AntiX

> **Discreet, screen-share-excluded AI desktop assistant written in pure Rust — region vision capture, multi-provider LLM routing, backgroundless layered HUD, and human-paced AutoWrite.**

![Rust](https://img.shields.io/badge/Built%20With-Rust-000000?style=flat-square&logo=rust)
![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11-18181B?style=flat-square)
![License](https://img.shields.io/badge/License-MIT-3F3F46?style=flat-square)

---

## 🚀 How to Use

1. **First-Time Setup (`System` Tab)**
   - Run **`AntiX.exe`** (it automatically shields itself with `WDA_EXCLUDEFROMCAPTURE` so it stays hidden on Discord/OBS/Zoom screen shares).
   - Open the **`System`** tab and paste an API key for **DeepSeek**, **Groq**, **NVIDIA NIM**, or **OpenRouter** (or point it at your relay), then click **Save** in the bottom bar.
2. **Select a Screen Area (`Home` Tab)**
   - Click **Area** to drag a box over the region you want to read (like a question or window), pick a model from the dropdown, and choose a prompt preset (**Default**, **Tassomai**, **Explain**, **Exam Final Answer**, or your own in **Prompts**).
3. **Ask AI & Read from the Floating HUD**
   - Press **`Insert`** (or click **Ask**) to capture that region and query the model (`F4` retries the last capture).
   - Answers appear in the backgroundless **Stealth Reply HUD**. Toggle click-through anytime with **`F2`**, or adjust HUD opacity, font, and ink color under **Home**.
4. **AutoWrite Answers Naturally (`Type` / `Chat` Tabs)**
   - Set your **WPM Range (60–350 WPM)**, **Delay (s)**, **Typos** toggle, and **Cadence** pauses.
   - Use **Click + Target Picker `(X, Y)`** if you want AntiX to click an input box first, then click **Write** or press **`F6`** to type clipboard text (`F7` pauses/resumes).
5. **Hide / Tray / Panic Controls**
   - Press **`F9`** to show/hide the main window, **`F10`** to hide everything, or **`F8`** for Panic Exit (terminates immediately and optionally clears the clipboard).

---

## 🛠️ Build From Source

```bash
cargo test
cargo build --release
```

---

## 📄 License

Open source under the [MIT License](LICENSE). Built by **wburoli**.
