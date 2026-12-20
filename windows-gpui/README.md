# Dola Lite for Windows — Rust + GPUI

Pure Rust Windows build using [GPUI](https://www.gpui.rs/) (via the
`gpui-kit` facade from [gpui-component](https://github.com/longbridge/gpui-component),
pinned by git rev in `Cargo.toml`). **No Tauri, no WebView, no Node.js.**

This replaces `windows-tauri/` (deprecated, kept in-tree until a follow-up
PR removes it). Settings/history are read from the same
`%APPDATA%\DolaLite` folder and the API key from the same Windows
Credential Manager entry (`DolaLite/OpenAIAPIKey`), so existing users keep
their configuration.

## Features (parity with the Tauri build)

- **Selection watcher** via Windows UI Automation (MTA COM,
  `CUIAutomation8`/`IUIAutomation2`, 500 ms timeouts, Per-Monitor V2 DPI).
  Password fields are skipped; the clipboard is never read for selection.
- **Quick-action pill** (Dịch / Tóm tắt / Giải thích) as a non-activating
  tool window (`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` +
  `WM_MOUSEACTIVATE → MA_NOACTIVATE`), so it never steals focus.
- **Result panel**: streaming Markdown (gpui-component `TextView` with
  stream fade), elapsed time, Copy ✓, Retry, Pin/Unpin, drag to move,
  resize with persisted size, Escape / outside-click / focus-loss dismiss.
- **History**: up to 200 entries, master–detail window, delete/clear,
  atomic JSON writes.
- **Provider**: OpenAI-compatible Chat Completions + Responses SSE,
  `/models` discovery, connection latency test, no-redirect HTTP.
- **Settings**: base URL, model, reasoning effort, wire API, API key in
  Windows Credential Manager, launch-at-login (per-user `Run` registry key).
- **Tray + hotkeys**: `tray-icon` menu (status, Settings, History,
  autostart toggle, Quit) and global hotkeys **Ctrl+Alt+,** (Settings) /
  **Ctrl+Alt+H** (History) via `global-hotkey`.
- Single-instance guard (named mutex).

## Build

Requires Rust stable (`x86_64-pc-windows-msvc`) and Visual Studio C++
Build Tools. No Node.js, no WebView2.

```powershell
cd windows-gpui
cargo test
cargo build --release
# -> target\release\dola-lite.exe
```

The crate also compiles and tests on Linux (Windows-only pieces are
`cfg(windows)`-gated), which is how the core logic is E2E-tested in CI
against a local mock provider (`tests/e2e.rs`).

## Known differences vs. the Tauri build

- **No NSIS installer yet** — releases ship a zipped `dola-lite.exe`.
  An installer (NSIS/WiX) is follow-up work.
- Pill/result/settings/history UI is native GPUI instead of HTML/CSS, so
  visuals differ slightly (layout and labels are equivalent).
- Global hotkeys are new (the Tauri build only had tray-menu accelerators).

## Manual Windows verification checklist

CI proves compilation + core-logic tests on `windows-latest`, but these
need a real Windows desktop:

1. Select text in Notepad/Chrome → pill appears without stealing focus.
2. Click Dịch → result streams, Copy/Retry/Pin work, Escape dismisses.
3. Password field selection shows no pill.
4. Tray menu opens Settings/History, autostart toggle persists, Quit exits.
5. Ctrl+Alt+, / Ctrl+Alt+H work while another app is focused.
6. Second launch does not create a second tray icon.
