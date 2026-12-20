//! System tray icon + global hotkeys.
//!
//! GPUI has no tray/hotkey support, so this uses the Tauri-ecosystem
//! `tray-icon` (muda menus) and `global-hotkey` crates on a dedicated
//! thread with its own Win32 message pump (both crates require an event
//! loop on the thread that created them). The thread forwards user intent
//! to the GPUI app as [`TrayEvent`]s and accepts [`TrayCommand`]s to
//! refresh menu labels.
//!
//! Hotkeys: Ctrl+Alt+, opens Settings, Ctrl+Alt+H opens History.
//! (The Tauri build only had menu accelerators; these are global so the
//! windows are reachable while another app is focused.)

#[cfg(windows)]
use std::sync::mpsc::Receiver;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEvent {
    OpenSettings,
    OpenHistory,
    ToggleAutostart,
    Quit,
}

#[derive(Debug, Clone)]
pub enum TrayCommand {
    /// Refresh the disabled status line + autostart checkmark.
    Refresh {
        status: String,
        autostart: bool,
    },
    Shutdown,
}

pub struct TrayHandle {
    commands: Sender<TrayCommand>,
}

impl TrayHandle {
    pub fn refresh(&self, status: String, autostart: bool) {
        let _ = self
            .commands
            .send(TrayCommand::Refresh { status, autostart });
    }
    pub fn shutdown(&self) {
        let _ = self.commands.send(TrayCommand::Shutdown);
    }
}

/// Spawns the tray thread (Windows only; no-op elsewhere so Linux dev/CI
/// builds still compile and run the core logic).
pub fn spawn(events: Sender<TrayEvent>) -> TrayHandle {
    let (commands, command_rx) = std::sync::mpsc::channel::<TrayCommand>();
    #[cfg(windows)]
    {
        std::thread::Builder::new()
            .name("dola-tray".to_owned())
            .spawn(move || windows_tray::run(events, command_rx))
            .ok();
    }
    #[cfg(not(windows))]
    {
        let _ = events;
        drop(command_rx);
    }
    TrayHandle { commands }
}

#[cfg(windows)]
mod windows_tray {
    use super::{Receiver, Sender, TrayCommand, TrayEvent};
    use global_hotkey::{
        GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
        hotkey::{Code, HotKey, Modifiers},
    };
    use tray_icon::{
        Icon, TrayIconBuilder,
        menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    };

    const ID_SETTINGS: &str = "settings";
    const ID_HISTORY: &str = "history";
    const ID_AUTOSTART: &str = "autostart";
    const ID_QUIT: &str = "quit";

    /// 32×32 RGBA icon drawn in code (dark rounded square, light "D" bars)
    /// so no binary asset has to ship in the repo.
    fn make_icon() -> Option<Icon> {
        const N: u32 = 32;
        let mut rgba = vec![0u8; (N * N * 4) as usize];
        for y in 0..N {
            for x in 0..N {
                let i = ((y * N + x) * 4) as usize;
                // Rounded-corner mask.
                let corner = |cx: i32, cy: i32| {
                    let dx = x as i32 - cx;
                    let dy = y as i32 - cy;
                    dx * dx + dy * dy > 64
                };
                let outside = (x < 8 && y < 8 && corner(8, 8))
                    || (x >= N - 8 && y < 8 && corner(N as i32 - 9, 8))
                    || (x < 8 && y >= N - 8 && corner(8, N as i32 - 9))
                    || (x >= N - 8 && y >= N - 8 && corner(N as i32 - 9, N as i32 - 9));
                if outside {
                    continue;
                }
                // "D": vertical stem + top/bottom bars + right curve column.
                let stem = (9..=12).contains(&x) && (8..=23).contains(&y);
                let top = (9..=19).contains(&x) && (8..=11).contains(&y);
                let bottom = (9..=19).contains(&x) && (20..=23).contains(&y);
                let right = (19..=22).contains(&x) && (11..=20).contains(&y);
                let (r, g, b) = if stem || top || bottom || right {
                    (245, 245, 247)
                } else {
                    (28, 28, 32)
                };
                rgba[i] = r;
                rgba[i + 1] = g;
                rgba[i + 2] = b;
                rgba[i + 3] = 255;
            }
        }
        Icon::from_rgba(rgba, N, N).ok()
    }

    pub fn run(events: Sender<TrayEvent>, commands: Receiver<TrayCommand>) {
        let menu = Menu::new();
        let title = MenuItem::with_id(
            "title",
            format!("Dola Lite {}", crate::APP_VERSION),
            false,
            None,
        );
        let status = MenuItem::with_id("status", "Đang khởi động…", false, None);
        let settings = MenuItem::with_id(ID_SETTINGS, "Cài đặt API…  Ctrl+Alt+,", true, None);
        let history = MenuItem::with_id(ID_HISTORY, "Lịch sử…  Ctrl+Alt+H", true, None);
        let autostart = CheckMenuItem::with_id(
            ID_AUTOSTART,
            "Khởi động cùng Windows",
            true,
            crate::autostart::is_enabled(),
            None,
        );
        let quit = MenuItem::with_id(ID_QUIT, "Thoát", true, None);
        let _ = menu.append_items(&[
            &title,
            &status,
            &PredefinedMenuItem::separator(),
            &settings,
            &history,
            &autostart,
            &PredefinedMenuItem::separator(),
            &quit,
        ]);

        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Dola Lite");
        if let Some(icon) = make_icon() {
            builder = builder.with_icon(icon);
        }
        let _tray = match builder.build() {
            Ok(tray) => tray,
            Err(_) => return,
        };

        // Global hotkeys on this thread's message loop.
        let hotkey_manager = GlobalHotKeyManager::new().ok();
        let settings_hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::Comma);
        let history_hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyH);
        if let Some(manager) = &hotkey_manager {
            let _ = manager.register(settings_hotkey);
            let _ = manager.register(history_hotkey);
        }

        let menu_rx = MenuEvent::receiver();
        let hotkey_rx = GlobalHotKeyEvent::receiver();

        loop {
            pump_messages();
            while let Ok(event) = menu_rx.try_recv() {
                let mapped = match event.id.as_ref() {
                    ID_SETTINGS => Some(TrayEvent::OpenSettings),
                    ID_HISTORY => Some(TrayEvent::OpenHistory),
                    ID_AUTOSTART => Some(TrayEvent::ToggleAutostart),
                    ID_QUIT => Some(TrayEvent::Quit),
                    _ => None,
                };
                if let Some(mapped) = mapped {
                    if events.send(mapped).is_err() {
                        return;
                    }
                }
            }
            while let Ok(event) = hotkey_rx.try_recv() {
                if event.state != HotKeyState::Pressed {
                    continue;
                }
                let mapped = if event.id == settings_hotkey.id() {
                    Some(TrayEvent::OpenSettings)
                } else if event.id == history_hotkey.id() {
                    Some(TrayEvent::OpenHistory)
                } else {
                    None
                };
                if let Some(mapped) = mapped {
                    if events.send(mapped).is_err() {
                        return;
                    }
                }
            }
            match commands.try_recv() {
                Ok(TrayCommand::Refresh {
                    status: text,
                    autostart: checked,
                }) => {
                    status.set_text(text);
                    autostart.set_checked(checked);
                }
                Ok(TrayCommand::Shutdown) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }

    fn pump_messages() {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        };
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
