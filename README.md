# Dola Lite

Lightweight desktop selection assistant for **macOS** (Swift/AppKit) and **Windows** (pure Rust + GPUI). Select text in any supported app to trigger a non-activating quick-action pill (**Dịch**, **Tóm tắt**, **Giải thích**) with live streaming Markdown results, pin/resize/move support, and private local history.

## Features

- **Selection-triggered quick actions:** Detects highlighted text via native OS accessibility APIs (macOS Accessibility / Windows UI Automation) — never reads or modifies your clipboard.
- **Three Vietnamese-first skills:**
  - **Dịch** — natural Vietnamese translation (prioritizes low reasoning effort for speed)
  - **Tóm tắt** — concise Vietnamese summary
  - **Giải thích** — plain-language explanation with structured steps and examples
- **Floating Result Panel:** Live streaming Markdown, elapsed timer, Copy confirmation (`✓`), Retry, Pin/Unpin, move & resize with persisted size, Escape/outside-click dismiss, and inline newest-first History tray.
- **Full History Browser:** Master–Detail window storing up to 200 completed entries locally (private, atomic writes; failed/cancelled requests are never saved).
- **OpenAI-compatible APIs:** Supports both **Chat Completions** (`/chat/completions`) and **Responses** (`/responses`), `/models` discovery (works even with blank model input), latency connection test, and no-redirect HTTP transport.
- **Launch at Login:** Native macOS `SMAppService.mainApp` and Windows per-user `Run` registry key.

## Repository Layout

- `Sources/DolaLite/`, `Tests/DolaLiteTests/`, `Package.swift`, `scripts/make-app.sh` — Native **macOS 13+** Swift/AppKit app
- `windows-gpui/` — **Windows 10/11 x64** pure Rust + GPUI app (no Tauri/WebView/Node); see `windows-gpui/README.md`
- `windows-tauri/` — **Deprecated** former Rust + Tauri 2 Windows app, kept until a follow-up PR removes it
- `windows-tauri/ui-automation-spike/` — Standalone Windows UI Automation diagnostic CLI
- `docs/superpowers/` — Feature specs and implementation plans

## Build & Test

### macOS (13+, Apple Silicon)

```bash
swift test
bash scripts/make-app.sh
cp -R DolaLite.app /Applications/DolaLite.app
```

### Windows (10/11 x64 — Rust + GPUI)

Requires Rust stable (`x86_64-pc-windows-msvc`) and Visual Studio C++ Build Tools. No Node.js or WebView2.

```powershell
cd windows-gpui
cargo test
cargo build --release
# -> target\release\dola-lite.exe
```

## Privacy & Security

- API keys are stored separately from history and never logged or written to UI storage (macOS: owner-only `0600` file inside `0700` Application Support directory; Windows: Windows Credential Manager).
- Secure/password inputs and Dola Lite's own windows are ignored by the selection watcher.
- HTTP redirects are disabled so `Authorization` headers cannot leak across hosts.
- No telemetry, accounts, or cloud sync.
