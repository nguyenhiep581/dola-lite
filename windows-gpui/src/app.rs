//! GPUI application: pill / result / settings / history windows plus the
//! coordinator that wires selection watcher, tray, hotkeys and provider
//! streaming together. Port of the Tauri build's `lib.rs` + `commands.rs`
//! + TypeScript views, with identical user-visible behavior.

extern crate gpui_kit as gpui;

use crate::history::{HistoryEntry, HistoryStore};
use crate::provider::{Skill, build_http_client, fetch_models, stream_skill, test_connection};
#[cfg(windows)]
use crate::selection::WatchAction;
use crate::selection::{
    Bounds as SelectionBounds, Selection, compute_floating_rect_from_rects, compute_result_rect,
};
#[cfg(not(windows))]
use crate::settings::secrets::MemorySecretStore;
use crate::settings::secrets::SecretStore;
use crate::settings::{ApiConfiguration, ApiCredentialsSnapshot, CHAT_WIRE, SettingsStore};
use crate::tray::{TrayEvent, TrayHandle};
use crate::windows_shell;
use gpui_kit::component::{
    Root,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputState},
    label::Label,
    switch::Switch,
    text::{TextView, TextViewState},
    v_flex,
};
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub fn skill_label(skill: Skill) -> &'static str {
    match skill {
        Skill::Translate => "Dịch",
        Skill::Summarize => "Tóm tắt",
        Skill::Explain => "Giải thích",
    }
}

#[derive(Default)]
struct Coordinator {
    last_selection: Option<Selection>,
    last_pill_rect: Option<SelectionBounds>,
    retry_request: Option<(Skill, String)>,
    is_pinned: bool,
    suspended: bool,
    generation: u64,
    active_abort: Option<tokio::task::AbortHandle>,
}

struct Shared {
    settings: Mutex<SettingsStore>,
    history: Mutex<HistoryStore>,
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
    stop: Arc<AtomicBool>,
    raw_input_hwnd: Arc<AtomicIsize>,
    pill_hwnd: AtomicIsize,
    result_hwnd: AtomicIsize,
    coordinator: Mutex<Coordinator>,
}

#[cfg_attr(not(windows), allow(dead_code))]
enum AppEvent {
    SelectionDetected(Selection),
    Deselection,
    OutsideClick,
    Escape,
    Tray(TrayEvent),
    RunSkill(Skill),
    Retry,
    TogglePin,
    CloseResult,
    CopyResult,
    OpenSettings,
    OpenHistory,
    SettingsSaved,
    ModelsFetched(Result<Vec<String>, String>),
    ConnectionTested(Result<crate::provider::ConnectionTestResult, String>),
    StreamChunk {
        generation: u64,
        chunk: String,
    },
    StreamDone {
        generation: u64,
        skill: Skill,
        source: String,
        model: String,
        result: Result<String, String>,
    },
}

type EventSender = UnboundedSender<AppEvent>;

fn hwnd_of(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match <Window as HasWindowHandle>::window_handle(window) {
        Ok(handle) => match handle.as_raw() {
            RawWindowHandle::Win32(win32) => win32.hwnd.get(),
            _ => 0,
        },
        Err(_) => 0,
    }
}

fn floating_options(width: f32, height: f32, resizable: bool) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(-4000.), px(-4000.)),
            size: size(px(width), px(height)),
        })),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: resizable,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        window_min_size: Some(size(px(280.), px(180.))),
        ..Default::default()
    }
}

fn normal_options(title: &str, width: f32, height: f32, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        )),
        titlebar: Some(TitlebarOptions {
            title: Some(title.to_owned().into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: false,
        show: false,
        kind: WindowKind::Normal,
        is_resizable: true,
        ..Default::default()
    }
}

// ---------------------------------------------------------------- Pill view

struct PillView {
    events: EventSender,
    preview: String,
}

impl Render for PillView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = h_flex()
            .id("pill")
            .size_full()
            .items_center()
            .gap_2()
            .px_3()
            .rounded_xl()
            .bg(rgb(0x1c1c20))
            .text_color(rgb(0xf5f5f7))
            .shadow_lg();
        for (id, skill) in [
            ("pill-translate", Skill::Translate),
            ("pill-summarize", Skill::Summarize),
            ("pill-explain", Skill::Explain),
        ] {
            let events = self.events.clone();
            row = row.child(
                Button::new(id)
                    .label(skill_label(skill))
                    .on_click(move |_, _, _| {
                        let _ = events.send(AppEvent::RunSkill(skill));
                    }),
            );
        }
        row.child(
            div()
                .flex_1()
                .overflow_hidden()
                .text_xs()
                .text_color(rgb(0xaeaeb2))
                .child(self.preview.clone()),
        )
    }
}

// -------------------------------------------------------------- Result view

struct ResultView {
    events: EventSender,
    _subscriptions: Vec<Subscription>,
    markdown: Entity<TextViewState>,
    scroll: ScrollHandle,
    skill: Skill,
    source: String,
    status: String,
    error: Option<String>,
    warning: Option<String>,
    pinned: bool,
    copied: bool,
    streaming: bool,
    started: Option<Instant>,
    elapsed: Option<f64>,
}

impl ResultView {
    fn new(
        events: EventSender,
        shared: Arc<Shared>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Persist panel size (logical px) as the user drag-resizes; the
        // file write happens on hide/quit via persist_result_size_if_dirty.
        let bounds_shared = shared.clone();
        let bounds_sub = cx.observe_window_bounds(window, move |_, window, _| {
            let size = window.bounds().size;
            if size.width > px(200.) && size.height > px(120.) {
                bounds_shared
                    .settings
                    .lock()
                    .unwrap()
                    .set_result_size_in_memory(
                        size.width.as_f32() as f64,
                        size.height.as_f32() as f64,
                    );
            }
        });
        // Focus-loss dismiss when unpinned (outside-click raw input covers
        // mouse; this covers Alt-Tab / keyboard focus changes).
        let activation_events = events.clone();
        let activation_shared = shared.clone();
        let activation_sub = cx.observe_window_activation(window, move |this, window, _| {
            if !window.is_window_active()
                && !this.pinned
                && windows_shell::is_hwnd_visible(
                    activation_shared.result_hwnd.load(Ordering::Acquire),
                )
            {
                let _ = activation_events.send(AppEvent::CloseResult);
            }
        });
        Self {
            events,
            _subscriptions: vec![bounds_sub, activation_sub],
            markdown: cx.new(|cx| TextViewState::markdown("", cx)),
            scroll: ScrollHandle::new(),
            skill: Skill::Translate,
            source: String::new(),
            status: String::new(),
            error: None,
            warning: None,
            pinned: false,
            copied: false,
            streaming: false,
            started: None,
            elapsed: None,
        }
    }

    fn begin(&mut self, skill: Skill, source: String, cx: &mut Context<Self>) {
        self.skill = skill;
        self.source = source;
        self.status = "Đang xử lý…".to_owned();
        self.error = None;
        self.warning = None;
        self.copied = false;
        self.streaming = true;
        self.started = Some(Instant::now());
        self.elapsed = None;
        self.markdown.update(cx, |state, cx| state.set_text("", cx));
        cx.notify();
    }

    fn push_chunk(&mut self, chunk: &str, cx: &mut Context<Self>) {
        self.markdown
            .update(cx, |state, cx| state.push_str(chunk, cx));
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn finish(&mut self, error: Option<String>, warning: Option<String>, cx: &mut Context<Self>) {
        self.streaming = false;
        self.elapsed = self.started.map(|t| t.elapsed().as_secs_f64());
        self.error = error;
        self.warning = warning;
        self.status = if self.error.is_some() {
            "Có lỗi xảy ra".to_owned()
        } else {
            "Hoàn tất".to_owned()
        };
        cx.notify();
    }
}

impl Render for ResultView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let events = self.events.clone();
        let header = h_flex()
            .id("result-header")
            .w_full()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(Label::new(format!(
                "{} · {}",
                skill_label(self.skill),
                self.status
            )))
            .child(div().flex_1())
            .child(
                Button::new("result-history")
                    .ghost()
                    .label("Lịch sử")
                    .on_click({
                        let events = events.clone();
                        move |_, _, _| {
                            let _ = events.send(AppEvent::OpenHistory);
                        }
                    }),
            )
            .child(
                Button::new("result-pin")
                    .ghost()
                    .label(if self.pinned { "Bỏ ghim" } else { "Ghim" })
                    .on_click({
                        let events = events.clone();
                        move |_, _, _| {
                            let _ = events.send(AppEvent::TogglePin);
                        }
                    }),
            )
            .child(Button::new("result-close").ghost().label("Đóng").on_click({
                let events = events.clone();
                move |_, _, _| {
                    let _ = events.send(AppEvent::CloseResult);
                }
            }));

        let mut body = v_flex()
            .id("result")
            .size_full()
            .rounded_xl()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x1c1c20))
            .shadow_lg()
            .child(header)
            .child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(rgb(0x6e6e73))
                    .child(crate::history::build_preview(&self.source)),
            );

        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .mx_3()
                    .my_2()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0xfff2f2))
                    .text_color(rgb(0xb00020))
                    .child(error.clone()),
            );
        }
        if let Some(warning) = &self.warning {
            body = body.child(
                div()
                    .mx_3()
                    .my_1()
                    .text_xs()
                    .text_color(rgb(0x9a6a00))
                    .child(warning.clone()),
            );
        }

        body = body.child(
            div()
                .id("result-scroll")
                .flex_1()
                .w_full()
                .px_3()
                .track_scroll(&self.scroll)
                .overflow_y_scroll()
                .child(
                    TextView::new(&self.markdown)
                        .selectable(true)
                        .stream_fade(true),
                ),
        );

        let elapsed_text = self
            .elapsed
            .map(|s| format!("{s:.1} giây"))
            .unwrap_or_default();
        let footer = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .child(
                Button::new("result-copy")
                    .primary()
                    .label(if self.copied {
                        "Đã chép ✓"
                    } else {
                        "Sao chép"
                    })
                    .on_click({
                        let events = events.clone();
                        move |_, _, _| {
                            let _ = events.send(AppEvent::CopyResult);
                        }
                    }),
            )
            .child(
                Button::new("result-retry")
                    .outline()
                    .label("Thử lại")
                    .on_click({
                        let events = events.clone();
                        move |_, _, _| {
                            let _ = events.send(AppEvent::Retry);
                        }
                    }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x6e6e73))
                    .child(elapsed_text),
            );
        body.child(footer)
    }
}

// ------------------------------------------------------------ Settings view

struct SettingsView {
    shared: Arc<Shared>,
    events: EventSender,
    base_url: Entity<InputState>,
    model: Entity<InputState>,
    api_key: Entity<InputState>,
    effort: String,
    wire_api: String,
    has_api_key: bool,
    initialization_error: Option<String>,
    autostart: bool,
    status: String,
    models: Vec<String>,
    busy: bool,
}

impl SettingsView {
    fn new(
        shared: Arc<Shared>,
        events: EventSender,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let base_url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://integrate.api.nvidia.com/v1")
        });
        let model = cx.new(|cx| InputState::new(window, cx).placeholder("Tên model"));
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Để trống nếu giữ key đã lưu")
                .masked(true)
        });
        let mut view = Self {
            shared,
            events,
            base_url,
            model,
            api_key,
            effort: "high".to_owned(),
            wire_api: CHAT_WIRE.to_owned(),
            has_api_key: false,
            initialization_error: None,
            autostart: crate::autostart::is_enabled(),
            status: String::new(),
            models: Vec::new(),
            busy: false,
        };
        view.reload(window, cx);
        view
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (config, has_key, init_error) = {
            let settings = self.shared.settings.lock().unwrap();
            (
                settings.configuration().clone(),
                settings.has_api_key(),
                settings.initialization_error().map(str::to_owned),
            )
        };
        self.base_url
            .update(cx, |s, cx| s.set_value(config.base_url, window, cx));
        self.model
            .update(cx, |s, cx| s.set_value(config.model, window, cx));
        self.api_key.update(cx, |s, cx| s.set_value("", window, cx));
        self.effort = config.reasoning_effort;
        self.wire_api = config.wire_api;
        self.has_api_key = has_key;
        self.initialization_error = init_error;
        self.autostart = crate::autostart::is_enabled();
        cx.notify();
    }

    fn entered_config(&self, cx: &App) -> ApiConfiguration {
        ApiConfiguration {
            base_url: self.base_url.read(cx).value().to_string(),
            model: self.model.read(cx).value().to_string(),
            reasoning_effort: self.effort.clone(),
            wire_api: self.wire_api.clone(),
        }
    }

    fn snapshot(&self, cx: &App) -> Result<ApiCredentialsSnapshot, String> {
        let entered = self.api_key.read(cx).value().to_string();
        let key = if entered.trim().is_empty() {
            self.shared
                .settings
                .lock()
                .unwrap()
                .read_api_key()
                .map_err(|e| e.to_string())?
        } else {
            crate::settings::validated_api_key(&entered).map_err(|e| e.to_string())?
        };
        let configuration = self
            .entered_config(cx)
            .validated()
            .map_err(|e| e.to_string())?;
        Ok(ApiCredentialsSnapshot {
            configuration,
            api_key: key,
        })
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = v_flex()
            .id("settings")
            .size_full()
            .p_4()
            .gap_3()
            .overflow_y_scroll()
            .child(Label::new(format!(
                "Cài đặt API — Dola Lite {}",
                crate::APP_VERSION
            )));

        if let Some(error) = &self.initialization_error {
            root = root.child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0xfff2f2))
                    .text_color(rgb(0xb00020))
                    .child(error.clone()),
            );
        }

        root = root
            .child(Label::new("Địa chỉ API (Base URL)"))
            .child(Input::new(&self.base_url))
            .child(Label::new("Model"))
            .child(Input::new(&self.model))
            .child(
                h_flex().gap_2().child(
                    Button::new("fetch-models")
                        .outline()
                        .label(if self.busy {
                            "Đang tải…"
                        } else {
                            "Lấy danh sách model"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.busy {
                                return;
                            }
                            match this.snapshot(cx) {
                                Ok(snapshot) => {
                                    this.busy = true;
                                    this.status = "Đang lấy danh sách model…".to_owned();
                                    let http = this.shared.http.clone();
                                    let events = this.events.clone();
                                    this.shared.runtime.spawn(async move {
                                        let result = fetch_models(
                                            &http,
                                            &snapshot.configuration,
                                            &snapshot.api_key,
                                        )
                                        .await
                                        .map_err(|e| e.to_string());
                                        let _ = events.send(AppEvent::ModelsFetched(result));
                                    });
                                }
                                Err(error) => this.status = error,
                            }
                            cx.notify();
                        })),
                ),
            );

        if !self.models.is_empty() {
            let mut list = v_flex().gap_1().child(Label::new("Chọn model:"));
            for (index, model) in self.models.iter().take(50).enumerate() {
                let model_name = model.clone();
                list = list.child(
                    Button::new(("model-choice", index))
                        .ghost()
                        .label(model.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.model
                                .update(cx, |s, cx| s.set_value(model_name.clone(), window, cx));
                            cx.notify();
                        })),
                );
            }
            root = root.child(list);
        }

        let effort = self.effort.clone();
        let wire = self.wire_api.clone();
        root = root
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Label::new("Mức suy luận:"))
                    .child(
                        Button::new("effort-cycle")
                            .outline()
                            .label(effort)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.effort = match this.effort.as_str() {
                                    "low" => "medium",
                                    "medium" => "high",
                                    _ => "low",
                                }
                                .to_owned();
                                cx.notify();
                            })),
                    )
                    .child(Label::new("Kiểu API:"))
                    .child(
                        Button::new("wire-cycle")
                            .outline()
                            .label(if wire == CHAT_WIRE {
                                "Chat Completions"
                            } else {
                                "Responses"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.wire_api = if this.wire_api == CHAT_WIRE {
                                    crate::settings::RESPONSES_WIRE.to_owned()
                                } else {
                                    CHAT_WIRE.to_owned()
                                };
                                cx.notify();
                            })),
                    ),
            )
            .child(Label::new(if self.has_api_key {
                "API key (đã lưu trong Credential Manager — để trống để giữ nguyên)"
            } else {
                "API key (lưu trong Windows Credential Manager)"
            }))
            .child(Input::new(&self.api_key))
            .child(
                Switch::new("autostart")
                    .checked(self.autostart)
                    .label("Khởi động cùng Windows")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        match crate::autostart::set_enabled(*checked) {
                            Ok(()) => {
                                this.autostart = *checked;
                                let _ = this.events.send(AppEvent::SettingsSaved);
                            }
                            Err(error) => this.status = error,
                        }
                        cx.notify();
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-settings")
                            .primary()
                            .label("Lưu cài đặt")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let config = this.entered_config(cx);
                                let entered = this.api_key.read(cx).value().to_string();
                                let result =
                                    this.shared.settings.lock().unwrap().save(&config, &entered);
                                match result {
                                    Ok(()) => {
                                        this.status = "Đã lưu cài đặt.".to_owned();
                                        this.reload(window, cx);
                                        let _ = this.events.send(AppEvent::SettingsSaved);
                                    }
                                    Err(error) => this.status = error.to_string(),
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("test-connection")
                            .outline()
                            .label("Kiểm tra kết nối")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.busy {
                                    return;
                                }
                                match this.snapshot(cx) {
                                    Ok(snapshot) => {
                                        this.busy = true;
                                        this.status = "Đang kiểm tra kết nối…".to_owned();
                                        let http = this.shared.http.clone();
                                        let events = this.events.clone();
                                        this.shared.runtime.spawn(async move {
                                            let result = test_connection(&http, &snapshot).await;
                                            let _ = events.send(AppEvent::ConnectionTested(result));
                                        });
                                    }
                                    Err(error) => this.status = error,
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("delete-key")
                            .ghost()
                            .label("Xóa API key")
                            .on_click(cx.listener(|this, _, _, cx| {
                                match this.shared.settings.lock().unwrap().delete_api_key() {
                                    Ok(()) => {
                                        this.has_api_key = false;
                                        this.status = "Đã xóa API key.".to_owned();
                                        let _ = this.events.send(AppEvent::SettingsSaved);
                                    }
                                    Err(error) => this.status = error.to_string(),
                                }
                                cx.notify();
                            })),
                    ),
            );

        if !self.status.is_empty() {
            root = root.child(div().text_sm().child(self.status.clone()));
        }
        root
    }
}

// ------------------------------------------------------------- History view

struct HistoryView {
    shared: Arc<Shared>,
    entries: Vec<HistoryEntry>,
    selected: Option<String>,
    detail: Entity<TextViewState>,
    has_read_error: bool,
}

impl HistoryView {
    fn new(shared: Arc<Shared>, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            shared,
            entries: Vec::new(),
            selected: None,
            detail: cx.new(|cx| TextViewState::markdown("", cx)),
            has_read_error: false,
        };
        view.reload(cx);
        view
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let response = self.shared.history.lock().unwrap().list();
        self.entries = response.entries;
        self.has_read_error = response.has_read_error;
        if self
            .selected
            .as_ref()
            .is_none_or(|id| !self.entries.iter().any(|e| &e.id == id))
        {
            self.selected = self.entries.first().map(|e| e.id.clone());
        }
        self.refresh_detail(cx);
        cx.notify();
    }

    fn refresh_detail(&mut self, cx: &mut Context<Self>) {
        let text = self
            .selected
            .as_ref()
            .and_then(|id| self.entries.iter().find(|e| &e.id == id))
            .map(|entry| {
                format!(
                    "**{}** · {} · {}\n\n---\n\n{}\n\n---\n\n{}",
                    skill_label(entry.skill),
                    entry.model,
                    entry.created_at.format("%d/%m/%Y %H:%M"),
                    entry.source_text,
                    entry.result_text
                )
            })
            .unwrap_or_else(|| "Chưa có mục lịch sử nào.".to_owned());
        self.detail
            .update(cx, |state, cx| state.set_text(&text, cx));
    }
}

impl Render for HistoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex()
            .id("history-list")
            .w(px(300.))
            .h_full()
            .gap_1()
            .overflow_y_scroll();
        if self.has_read_error {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(0xb00020))
                    .child("Không đọc được file lịch sử."),
            );
        }
        for entry in &self.entries {
            let id = entry.id.clone();
            let label = format!("{} · {}", skill_label(entry.skill), entry.source_preview);
            let selected = self.selected.as_deref() == Some(entry.id.as_str());
            list = list.child(
                if selected {
                    Button::new(SharedString::from(format!("history-entry-{}", entry.id))).primary()
                } else {
                    Button::new(SharedString::from(format!("history-entry-{}", entry.id))).ghost()
                }
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(id.clone());
                    this.refresh_detail(cx);
                    cx.notify();
                })),
            );
        }

        let detail = v_flex()
            .flex_1()
            .h_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("history-delete")
                            .outline()
                            .label("Xóa mục này")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(id) = this.selected.clone() {
                                    let _ = this.shared.history.lock().unwrap().remove(&id);
                                    this.selected = None;
                                    this.reload(cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("history-clear")
                            .ghost()
                            .label("Xóa toàn bộ")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.shared.history.lock().unwrap().remove_all();
                                this.selected = None;
                                this.reload(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id("history-detail")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(TextView::new(&self.detail).selectable(true)),
            );

        h_flex()
            .id("history")
            .size_full()
            .p_3()
            .gap_3()
            .child(list)
            .child(detail)
    }
}

// ---------------------------------------------------------------- Controller

struct Controller {
    shared: Arc<Shared>,
    events: EventSender,
    tray: TrayHandle,
    pill: Option<WindowHandle<Root>>,
    pill_view: Option<Entity<PillView>>,
    result: Option<WindowHandle<Root>>,
    result_view: Option<Entity<ResultView>>,
    settings_window: Option<WindowHandle<Root>>,
    settings_view: Option<Entity<SettingsView>>,
    history_window: Option<WindowHandle<Root>>,
    history_view: Option<Entity<HistoryView>>,
    last_result_text: String,
}

impl Controller {
    fn tray_status(&self) -> String {
        let settings = self.shared.settings.lock().unwrap();
        if settings.has_api_key() {
            format!("Model: {}", settings.configuration().model)
        } else {
            "Chưa có API key".to_owned()
        }
    }

    fn refresh_tray(&self) {
        self.tray
            .refresh(self.tray_status(), crate::autostart::is_enabled());
    }

    fn hide_pill(&self) {
        windows_shell::hide_hwnd_on_main_thread(self.shared.pill_hwnd.load(Ordering::Acquire));
    }

    fn hide_result(&self) {
        let _ = self
            .shared
            .settings
            .lock()
            .unwrap()
            .persist_result_size_if_dirty();
        windows_shell::hide_hwnd_on_main_thread(self.shared.result_hwnd.load(Ordering::Acquire));
    }

    fn cancel_active(&self) {
        let mut coord = self.shared.coordinator.lock().unwrap();
        coord.generation = coord.generation.wrapping_add(1);
        if let Some(abort) = coord.active_abort.take() {
            abort.abort();
        }
    }

    fn cancel_and_hide_result(&mut self, cx: &mut Context<Self>) {
        self.cancel_active();
        self.shared.coordinator.lock().unwrap().is_pinned = false;
        if let Some(view) = &self.result_view {
            view.update(cx, |view, cx| {
                view.pinned = false;
                view.streaming = false;
                cx.notify();
            });
        }
        self.hide_result();
    }

    fn on_selection(&mut self, selection: Selection, cx: &mut Context<Self>) {
        let (suspended, pinned) = {
            let mut coord = self.shared.coordinator.lock().unwrap();
            coord.last_selection = Some(selection.clone());
            (coord.suspended, coord.is_pinned)
        };
        if suspended {
            return;
        }
        if !pinned {
            self.cancel_and_hide_result(cx);
        }
        let monitors = windows_shell::monitor_work_areas();
        let (x, y, w, h) = compute_floating_rect_from_rects(
            336.0,
            68.0,
            &selection.rects,
            selection.bounds,
            selection.cursor,
            &monitors,
        );
        self.shared.coordinator.lock().unwrap().last_pill_rect = Some(SelectionBounds {
            x: x as f64,
            y: y as f64,
            width: w as f64,
            height: h as f64,
        });
        if let Some(view) = &self.pill_view {
            let preview = crate::history::build_preview(&selection.text);
            view.update(cx, |view, cx| {
                view.preview = preview;
                cx.notify();
            });
        }
        windows_shell::show_pill_at_on_main_thread(
            self.shared.pill_hwnd.load(Ordering::Acquire),
            x,
            y,
            w as i32,
            h as i32,
        );
    }

    fn on_deselection(&mut self, cx: &mut Context<Self>) {
        let pinned = {
            let mut coord = self.shared.coordinator.lock().unwrap();
            coord.last_selection = None;
            coord.last_pill_rect = None;
            coord.is_pinned
        };
        self.hide_pill();
        if !pinned {
            self.cancel_and_hide_result(cx);
        }
    }

    fn on_outside_click(&mut self, cx: &mut Context<Self>) {
        if windows_shell::is_hwnd_visible(self.shared.pill_hwnd.load(Ordering::Acquire)) {
            self.shared.coordinator.lock().unwrap().last_pill_rect = None;
            self.hide_pill();
        }
        let result_hwnd = self.shared.result_hwnd.load(Ordering::Acquire);
        if !windows_shell::is_hwnd_visible(result_hwnd) {
            return;
        }
        if !self.shared.coordinator.lock().unwrap().is_pinned {
            self.cancel_and_hide_result(cx);
        }
    }

    fn on_escape(&mut self, cx: &mut Context<Self>) {
        self.hide_pill();
        let result_hwnd = self.shared.result_hwnd.load(Ordering::Acquire);
        if !windows_shell::is_hwnd_visible(result_hwnd) {
            return;
        }
        let pinned = self.shared.coordinator.lock().unwrap().is_pinned;
        if !pinned || windows_shell::is_hwnd_foreground(result_hwnd) {
            self.cancel_and_hide_result(cx);
        }
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        {
            let mut coord = self.shared.coordinator.lock().unwrap();
            coord.suspended = true;
        }
        self.hide_pill();
        if let (Some(handle), Some(view)) = (self.settings_window, self.settings_view.clone()) {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.reload(window, cx));
                window.activate_window();
            });
        }
    }

    fn open_history(&mut self, cx: &mut Context<Self>) {
        if let (Some(handle), Some(view)) = (self.history_window, self.history_view.clone()) {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.reload(cx));
                window.activate_window();
            });
        }
    }

    fn run_skill(&mut self, skill: Skill, cx: &mut Context<Self>) {
        let source = {
            let coord = self.shared.coordinator.lock().unwrap();
            coord
                .last_selection
                .as_ref()
                .map(|selection| selection.text.clone())
        };
        let Some(source) = source else {
            return;
        };
        self.start_stream(skill, source, cx);
    }

    fn start_stream(&mut self, skill: Skill, source: String, cx: &mut Context<Self>) {
        let snapshot = {
            let settings = self.shared.settings.lock().unwrap();
            settings.snapshot()
        };
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(_) => {
                self.open_settings(cx);
                return;
            }
        };

        self.hide_pill();
        let generation = {
            let mut coord = self.shared.coordinator.lock().unwrap();
            coord.generation = coord.generation.wrapping_add(1);
            if let Some(abort) = coord.active_abort.take() {
                abort.abort();
            }
            coord.retry_request = Some((skill, source.clone()));
            coord.is_pinned = false;
            coord.generation
        };
        self.last_result_text.clear();

        if let Some(view) = &self.result_view {
            view.update(cx, |view, cx| {
                view.pinned = false;
                view.begin(skill, source.clone(), cx);
            });
        }

        // Place the result panel anchored at the pill (or cursor), using the
        // remembered logical size.
        let panel = self.shared.settings.lock().unwrap().result_size();
        let (pill_rect, cursor) = {
            let coord = self.shared.coordinator.lock().unwrap();
            (
                coord.last_pill_rect,
                coord
                    .last_selection
                    .as_ref()
                    .and_then(|selection| selection.cursor),
            )
        };
        let monitors = windows_shell::monitor_work_areas();
        let (x, y, w, h) = compute_result_rect(
            panel.width,
            panel.height,
            pill_rect,
            cursor.or_else(windows_shell::current_cursor_pos),
            &monitors,
        );
        windows_shell::show_result_at_on_main_thread(
            self.shared.result_hwnd.load(Ordering::Acquire),
            x,
            y,
            w as i32,
            h as i32,
            &AtomicBool::new(false),
        );
        if let Some(handle) = self.result {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }

        let http = self.shared.http.clone();
        let events = self.events.clone();
        let model = snapshot.configuration.model.clone();
        let task = self.shared.runtime.spawn(async move {
            let chunk_events = events.clone();
            let result = stream_skill(&http, &snapshot, skill, &source, move |chunk| {
                let _ = chunk_events.send(AppEvent::StreamChunk {
                    generation,
                    chunk: chunk.to_owned(),
                });
            })
            .await
            .map_err(|error| error.to_string());
            let _ = events.send(AppEvent::StreamDone {
                generation,
                skill,
                source,
                model,
                result,
            });
        });
        self.shared.coordinator.lock().unwrap().active_abort = Some(task.abort_handle());
    }

    fn on_stream_done(
        &mut self,
        generation: u64,
        skill: Skill,
        source: String,
        model: String,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        {
            let mut coord = self.shared.coordinator.lock().unwrap();
            if coord.generation != generation {
                return;
            }
            coord.active_abort = None;
        }
        match result {
            Ok(text) => {
                self.last_result_text = text.clone();
                let mut warning = None;
                if !text.trim().is_empty() {
                    let entry = HistoryEntry::new(skill, model, source, text);
                    if let Err(error) = self.shared.history.lock().unwrap().add(entry) {
                        warning = Some(error.to_string());
                    }
                }
                if let Some(view) = &self.result_view {
                    view.update(cx, |view, cx| view.finish(None, warning, cx));
                }
            }
            Err(message) => {
                if let Some(view) = &self.result_view {
                    view.update(cx, |view, cx| view.finish(Some(message), None, cx));
                }
            }
        }
    }

    fn handle(&mut self, event: AppEvent, cx: &mut Context<Self>) {
        match event {
            AppEvent::SelectionDetected(selection) => self.on_selection(selection, cx),
            AppEvent::Deselection => self.on_deselection(cx),
            AppEvent::OutsideClick => self.on_outside_click(cx),
            AppEvent::Escape => self.on_escape(cx),
            AppEvent::Tray(TrayEvent::OpenSettings) => self.open_settings(cx),
            AppEvent::Tray(TrayEvent::OpenHistory) => self.open_history(cx),
            AppEvent::Tray(TrayEvent::ToggleAutostart) => {
                let _ = crate::autostart::set_enabled(!crate::autostart::is_enabled());
                self.refresh_tray();
            }
            AppEvent::Tray(TrayEvent::Quit) => self.quit(cx),
            AppEvent::RunSkill(skill) => self.run_skill(skill, cx),
            AppEvent::Retry => {
                let retry = self
                    .shared
                    .coordinator
                    .lock()
                    .unwrap()
                    .retry_request
                    .clone();
                if let Some((skill, source)) = retry {
                    // Keep the panel in place: clear the pill anchor so the
                    // panel re-anchors at the cursor only if it was hidden.
                    self.start_stream(skill, source, cx);
                }
            }
            AppEvent::TogglePin => {
                let pinned = {
                    let mut coord = self.shared.coordinator.lock().unwrap();
                    coord.is_pinned = !coord.is_pinned;
                    coord.is_pinned
                };
                if let Some(view) = &self.result_view {
                    view.update(cx, |view, cx| {
                        view.pinned = pinned;
                        cx.notify();
                    });
                }
            }
            AppEvent::CloseResult => self.cancel_and_hide_result(cx),
            AppEvent::CopyResult => {
                if !self.last_result_text.is_empty()
                    && windows_shell::set_clipboard_text(&self.last_result_text).is_ok()
                {
                    if let Some(view) = &self.result_view {
                        view.update(cx, |view, cx| {
                            view.copied = true;
                            cx.notify();
                        });
                    }
                }
            }
            AppEvent::OpenSettings => self.open_settings(cx),
            AppEvent::OpenHistory => self.open_history(cx),
            AppEvent::SettingsSaved => {
                self.shared.coordinator.lock().unwrap().suspended = false;
                self.refresh_tray();
            }
            AppEvent::ModelsFetched(result) => {
                if let Some(view) = &self.settings_view {
                    view.update(cx, |view, cx| {
                        view.busy = false;
                        match result {
                            Ok(models) => {
                                view.status = format!("Đã tải {} model.", models.len());
                                view.models = models;
                            }
                            Err(error) => view.status = error,
                        }
                        cx.notify();
                    });
                }
            }
            AppEvent::ConnectionTested(result) => {
                if let Some(view) = &self.settings_view {
                    view.update(cx, |view, cx| {
                        view.busy = false;
                        view.status = match result {
                            Ok(test) if test.received => format!(
                                "Kết nối tốt — nhận phản hồi sau {:.2} giây.",
                                test.elapsed_seconds
                            ),
                            Ok(_) => "Kết nối được nhưng không nhận được nội dung.".to_owned(),
                            Err(error) => error,
                        };
                        cx.notify();
                    });
                }
            }
            AppEvent::StreamChunk { generation, chunk } => {
                let current = self.shared.coordinator.lock().unwrap().generation;
                if current == generation {
                    self.last_result_text.push_str(&chunk);
                    if let Some(view) = &self.result_view {
                        view.update(cx, |view, cx| view.push_chunk(&chunk, cx));
                    }
                }
            }
            AppEvent::StreamDone {
                generation,
                skill,
                source,
                model,
                result,
            } => self.on_stream_done(generation, skill, source, model, result, cx),
        }
    }

    fn quit(&mut self, cx: &mut Context<Self>) {
        self.shared.stop.store(true, Ordering::SeqCst);
        windows_shell::shutdown_raw_input_watcher(&self.shared.raw_input_hwnd);
        self.cancel_active();
        let _ = self
            .shared
            .settings
            .lock()
            .unwrap()
            .persist_result_size_if_dirty();
        self.tray.shutdown();
        cx.quit();
    }
}

impl Render for Controller {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // The controller lives in a hidden 1×1 window; it only coordinates.
        div().size_full()
    }
}

// -------------------------------------------------------------------- Entry

pub fn run() {
    let Some(_single_instance) = windows_shell::SingleInstanceGuard::acquire() else {
        // Another instance already owns the tray + watcher.
        return;
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let runtime_handle = runtime.handle().clone();
    // Keep the runtime alive for the process lifetime; GPUI owns the main
    // thread event loop below.
    std::mem::forget(runtime);

    let data_dir = crate::app_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let secrets: Box<dyn SecretStore> = {
        #[cfg(windows)]
        {
            Box::new(crate::settings::secrets::WindowsCredentialStore)
        }
        #[cfg(not(windows))]
        {
            Box::new(MemorySecretStore::default())
        }
    };
    let shared = Arc::new(Shared {
        settings: Mutex::new(SettingsStore::new(data_dir.clone(), secrets)),
        history: Mutex::new(HistoryStore::new(data_dir)),
        http: build_http_client().expect("HTTP client initialization"),
        runtime: runtime_handle,
        stop: Arc::new(AtomicBool::new(false)),
        raw_input_hwnd: Arc::new(AtomicIsize::new(0)),
        pill_hwnd: AtomicIsize::new(0),
        result_hwnd: AtomicIsize::new(0),
        coordinator: Mutex::new(Coordinator::default()),
    });

    let (event_tx, event_rx) = unbounded_channel::<AppEvent>();

    // Tray thread -> AppEvent bridge.
    let (tray_tx, tray_rx) = std::sync::mpsc::channel::<TrayEvent>();
    let tray = crate::tray::spawn(tray_tx);
    {
        let event_tx = event_tx.clone();
        std::thread::Builder::new()
            .name("dola-tray-bridge".to_owned())
            .spawn(move || {
                while let Ok(event) = tray_rx.recv() {
                    if event_tx.send(AppEvent::Tray(event)).is_err() {
                        break;
                    }
                }
            })
            .ok();
    }

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let controller = cx.new(|_| Controller {
                shared: shared.clone(),
                events: event_tx.clone(),
                tray,
                pill: None,
                pill_view: None,
                result: None,
                result_view: None,
                settings_window: None,
                settings_view: None,
                history_window: None,
                history_view: None,
                last_result_text: String::new(),
            });

            // Event loop: every watcher/tray/UI/stream event funnels here.
            cx.spawn({
                let controller = controller.clone();
                let mut event_rx: UnboundedReceiver<AppEvent> = event_rx;
                async move |cx| {
                    while let Some(event) = event_rx.recv().await {
                        let _ = controller.update(cx, |controller, cx| {
                            controller.handle(event, cx);
                        });
                    }
                }
            })
            .detach();

            // Open the four windows (hidden), capture HWNDs, then start the
            // selection + raw-input watchers.
            cx.spawn({
                let controller = controller.clone();
                let shared = shared.clone();
                let event_tx = event_tx.clone();
                async move |cx| {
                    open_windows(controller, shared, event_tx, cx).await;
                }
            })
            .detach();
        });
}

async fn open_windows(
    controller: Entity<Controller>,
    shared: Arc<Shared>,
    event_tx: EventSender,
    cx: &mut AsyncApp,
) {
    use std::cell::RefCell;
    use std::rc::Rc;

    // Pill (non-activating, tool window).
    let pill_view_slot: Rc<RefCell<Option<Entity<PillView>>>> = Rc::new(RefCell::new(None));
    let pill = cx.update(|cx| {
        let slot = pill_view_slot.clone();
        let events = event_tx.clone();
        cx.open_window(floating_options(336., 68., false), move |window, cx| {
            let view = cx.new(|_| PillView {
                events: events.clone(),
                preview: String::new(),
            });
            *slot.borrow_mut() = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        })
    });
    let pill = pill.await.ok();

    // Result panel.
    let panel = shared.settings.lock().unwrap().result_size();
    let result_view_slot: Rc<RefCell<Option<Entity<ResultView>>>> = Rc::new(RefCell::new(None));
    let result = cx.update(|cx| {
        let slot = result_view_slot.clone();
        let events = event_tx.clone();
        let shared = shared.clone();
        cx.open_window(
            floating_options(panel.width as f32, panel.height as f32, true),
            move |window, cx| {
                let view = cx.new(|cx| ResultView::new(events.clone(), shared.clone(), window, cx));
                *slot.borrow_mut() = Some(view.clone());
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
    });
    let result = result.await.ok();

    // Settings.
    let settings_view_slot: Rc<RefCell<Option<Entity<SettingsView>>>> = Rc::new(RefCell::new(None));
    let settings_window = cx.update(|cx| {
        let slot = settings_view_slot.clone();
        let events = event_tx.clone();
        let shared = shared.clone();
        cx.open_window(
            normal_options("Cài đặt API — Dola Lite", 560., 640., cx),
            move |window, cx| {
                let view =
                    cx.new(|cx| SettingsView::new(shared.clone(), events.clone(), window, cx));
                *slot.borrow_mut() = Some(view.clone());
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
    });
    let settings_window = settings_window.await.ok();

    // History.
    let history_view_slot: Rc<RefCell<Option<Entity<HistoryView>>>> = Rc::new(RefCell::new(None));
    let history_window = cx.update(|cx| {
        let slot = history_view_slot.clone();
        let shared = shared.clone();
        cx.open_window(
            normal_options("Lịch sử — Dola Lite", 860., 560., cx),
            move |window, cx| {
                let view = cx.new(|cx| HistoryView::new(shared.clone(), cx));
                *slot.borrow_mut() = Some(view.clone());
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
    });
    let history_window = history_window.await.ok();

    let _ = cx.update(|cx| {
        // Capture HWNDs + apply Win32 styles + close-to-hide behavior.
        if let Some(handle) = pill {
            let _ = handle.update(cx, |_, window, _| {
                let hwnd = hwnd_of(window);
                shared.pill_hwnd.store(hwnd, Ordering::Release);
                windows_shell::configure_non_activating_window(hwnd);
            });
        }
        if let Some(handle) = result {
            let events = event_tx.clone();
            let _ = handle.update(cx, |_, window, cx| {
                let hwnd = hwnd_of(window);
                shared.result_hwnd.store(hwnd, Ordering::Release);
                windows_shell::configure_frameless_transparent_window(hwnd);
                window.on_window_should_close(cx, move |_, _| {
                    let _ = events.send(AppEvent::CloseResult);
                    false
                });
            });
        }
        if let Some(handle) = settings_window {
            let shared_close = shared.clone();
            let events = event_tx.clone();
            let _ = handle.update(cx, |_, window, cx| {
                let hwnd = hwnd_of(window);
                window.on_window_should_close(cx, move |_, _| {
                    shared_close.coordinator.lock().unwrap().suspended = false;
                    windows_shell::hide_hwnd_on_main_thread(hwnd);
                    let _ = events.send(AppEvent::SettingsSaved);
                    false
                });
            });
        }
        if let Some(handle) = history_window {
            let _ = handle.update(cx, |_, window, cx| {
                let hwnd = hwnd_of(window);
                window.on_window_should_close(cx, move |_, _| {
                    windows_shell::hide_hwnd_on_main_thread(hwnd);
                    false
                });
            });
        }

        controller.update(cx, |controller, _| {
            controller.pill = pill;
            controller.pill_view = pill_view_slot.borrow().clone();
            controller.result = result;
            controller.result_view = result_view_slot.borrow().clone();
            controller.settings_window = settings_window;
            controller.settings_view = settings_view_slot.borrow().clone();
            controller.history_window = history_window;
            controller.history_view = history_view_slot.borrow().clone();
            controller.refresh_tray();
        });

        // Watchers (Windows): UI Automation selection + raw input.
        #[cfg(windows)]
        {
            let pill_hwnd = shared.pill_hwnd.load(Ordering::Acquire);
            let result_hwnd = shared.result_hwnd.load(Ordering::Acquire);
            let selection_events = event_tx.clone();
            crate::selection::windows_uia::spawn_selection_worker(
                shared.stop.clone(),
                pill_hwnd,
                result_hwnd,
                move |action| match action {
                    WatchAction::EmitSelection(selection) => {
                        let _ = selection_events.send(AppEvent::SelectionDetected(selection));
                    }
                    WatchAction::EmitDeselection => {
                        let _ = selection_events.send(AppEvent::Deselection);
                    }
                    WatchAction::None => {}
                },
            );
            let click_events = event_tx.clone();
            let escape_events = event_tx.clone();
            windows_shell::spawn_raw_input_watcher(
                pill_hwnd,
                result_hwnd,
                shared.stop.clone(),
                shared.raw_input_hwnd.clone(),
                move || {
                    let _ = click_events.send(AppEvent::OutsideClick);
                },
                move || {
                    let _ = escape_events.send(AppEvent::Escape);
                },
            );
        }

        // First run / missing key: open Settings.
        if !shared.settings.lock().unwrap().has_api_key() {
            let _ = event_tx.send(AppEvent::OpenSettings);
        }
    });
}
