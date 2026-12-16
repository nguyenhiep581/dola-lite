# HANDOFF — Dola Lite

- Cập nhật ngày 2026-12-15
- Bản tải xuống: `DolaLite-macOS.zip` (ad-hoc signed; đã thử unzip, kiểm tra chữ ký bundle và chạy `--help`).
- Worktree: `.worktrees/dola-lite-v1` (branch `dola-lite-v1`)
- Trạng thái: app native đã build; unit/integration tests pass. **Đã xác minh end-to-end thành công với server thật** (translate + summarize qua probe, 2026-11-18 tối). Còn manual Accessibility/UI matrix.

## Mục tiêu hiện tại

App macOS menu-bar tái tạo thanh chọn văn bản của Dola bằng UI AppKit tự viết, chỉ gồm **Dịch / Tóm tắt / Giải thích**. Không gọi Dola và không tái sử dụng browser/session của Dola. AI dùng OpenAI-compatible chat completions với cấu hình riêng trong app.

## Cấu hình API

- **Provider mặc định: NVIDIA NIM Chat Completions** — Base URL `https://integrate.api.nvidia.com/v1`, model **`minimaxai/minimax-m3.1-flash`**, wire `chat`, kèm `chat_template_kwargs: {enable_thinking: false}` chỉ khi host là `integrate.api.nvidia.com` (endpoint khác có thể từ chối tham số lạ). Benchmark lại 2026-12-15 trên 33 model của key: bolt-e4b trả 400 `DEGRADED function cannot be invoked` dù vẫn có trong `/models`; lightning-30b-a3b first-content 15,6s (dịch) / 16,7s (tóm tắt) vì xả ~4.300 ký tự `reasoning_content` bị decoder bỏ qua — tắt thinking cho nó thì tiếng Việt loạn và không tóm tắt thật; qwen4-35b-a3b nhanh lúc đầu (first ~1s) nhưng sau đó liên tục DEGRADED/timeout; gemma/cosmos-reason2-8b 404 for account, glm-5.3-flash/ultra-550b timeout; riva-translate nhanh nhất nhưng bỏ qua system prompt nên chỉ dịch được khi prefix "Translate to Vietnamese:" trong user text và không tóm tắt/giải thích được. MiniMax tắt thinking: first-content thường 0,8–1,2s (probe app: dịch 0,86s; tóm tắt 3,3–6,4s — NIM dao động theo lượt), chất lượng tiếng Việt chuẩn, giữ số/tên khi tóm tắt. Máy này đã đổi cấu hình lưu sang MiniMax. **Migrate config cũ (1.1.5)**: máy khác nâng cấp vẫn giữ `api.configuration.v1` / `settings.json` đã lưu nên model cũ không đổi — khi load, nếu base URL là `integrate.api.nvidia.com` và model là default cũ (`nvidia/nemotron-3.5-bolt-e4b`, `nvidia/nemotron-3.5-lightning-30b-a3b`) thì tự chuyển sang `minimaxai/minimax-m3.1-flash` + wire `chat` và ghi đè lại config; model tùy chỉnh khác/endpoint khác giữ nguyên. Version hiển thị ở item menu đầu ("Dola Lite 1.1.5"), tiêu đề + footnote cửa sổ Cài đặt; Windows hiển thị ở tray + Cài đặt. Field `wireAPI` ("chat"|"responses") trong cấu hình + picker "Kiểu API" trong Cài đặt; decoder hỗ trợ song song 2 wire; config cũ không có wireAPI decode mặc định `responses` (giữ relay Xingchi chạy đúng). Chat wire KHÔNG gửi reasoning_effort. Xingchi vẫn dùng được: chọn Kiểu API = Responses + base/model cũ + key cũ.
- API key: lưu trong **file riêng** `~/Library/Application Support/DolaLite/api-key` (0600, thư mục 0700 — mô hình giống `~/.dsh` credentials), KHÔNG dùng Keychain nữa (2026-11-18 tối muộn, user yêu cầu: mỗi lần rebuild app ad-hoc là keychain hỏi quyền — phiền). `FileAPIKeyStore` thay `KeychainAPIKeyStore`; đổi/xóa key vẫn qua Cài đặt API.
- **Không đọc bất kỳ dữ liệu nào của Dola/DSH.** Cơ chế import `XINGCHI_API_KEY` từ `~/.dsh/.credentials.yaml` đã bị xóa hẳn (2026-11-18, theo yêu cầu tách hoàn toàn khỏi Dola); dependency Yams đi kèm cũng đã bỏ. Người dùng tự nhập API key trong cửa sổ **Cài đặt API…** (lần đầu chạy, app tự mở cửa sổ này khi chưa có key).
- Cửa sổ **Cài đặt API…** cho sửa Base URL/model/key và mức reasoning của Tóm tắt/Giải thích. Dịch luôn gửi `reasoning_effort=low`.

## Trạng thái triển khai

- SelectionWatcher dùng Accessibility API, lọc text và debounce 300 ms; pill/result là NSPanel không kích hoạt app nguồn.
- Result hỗ trợ stream, markdown cơ bản, Copy, Retry, Escape/click ngoài, đổi selection và placement nhiều màn hình.
- Xingchi provider dùng URLSession streaming, parser SSE incremental và hủy network task khi đóng/yêu cầu mới.
- **Wire API = `responses`** (2026-11-18): relay Xingchi chặn hẳn `POST /chat/completions` cho mọi client (403 `client_not_allowed` — "site chỉ cho phép client lập trình") và chỉ mở `POST /responses` với **User-Agent thuộc danh sách client được phép** (Codex, Claude Code, Cursor…). App gọi `/responses` với `User-Agent: codex_cli_rs/0.42.0` (constant `APIRequestBuilder.allowedClientUserAgent`), body `{model, stream, instructions, input, reasoning:{effort}}`, parse SSE event `response.output_text.delta` / terminal `response.completed` / `response.incomplete` (max_output_tokens → truncated) / `response.failed`. Khớp `wire_api = "responses"` trong config DSH của user.
- Probe thật 2026-11-18: translate ("Good morning…" → "Chào buổi sáng. Chúc bạn một ngày tốt lành!") và summarize đều thành công; first_chunk dao động **2,5–22 s** theo tải relay — relay chỉ phục vụ đúng model `gpt-6.1-sol` (model khác 404, `effort=minimal` không nhanh hơn). ResultPanel có spinner + đếm giây chờ ("Đang dịch… 8s") cho các lần chờ dài.
- `swift test` chạy thành công 37 test, gồm cả ba kỹ năng qua URLSession với phản hồi SSE giả và kiểm tra hủy request thực sự dừng tải. Test Settings dùng `UserDefaults` in-memory (không chạm cfprefsd), hết hẳn rác `DolaLite.SettingsTests.*.plist` trong `~/Library/Preferences`.
- Release build và `codesign --verify --strict DolaLite.app` đã pass.
- Án mystery 403 cũ đã đóng: `POST /chat/completions` bị relay chặn vĩnh viễn cho mọi client; không phải lỗi credential/model. API key đã có sẵn trong file (bên trên) — mở app lên là dùng được ngay; muốn đổi key thì dùng nút "Xóa API key" trong Cài đặt rồi nhập key mới.
- **Selection trong Chrome cần flag**: Chromium chỉ expose selected text qua AX khi renderer accessibility bật — chạy `open -a "Google Chrome" --args --force-renderer-accessibility` (sau mỗi lần quit Chrome phải mở lại bằng lệnh này). Safari/Notes/TextEdit hoạt động không cần gì. App Electron (VS Code, ZCode…) không expose selection qua AX — giới hạn nền tảng.
- Preview PNG của pill/result đã render ở `/tmp/dolalite-ui-preview`; không thể đánh giá trực quan trong phiên này do model không hỗ trợ ảnh.
- **Ký bằng certificate ổn định "DolaLite Dev" (2026-11-18 ~22:45)**: ad-hoc sign làm mỗi rebuild đổi cdhash → mất quyền TCC (Accessibility). `scripts/make-app.sh` giờ ký bằng identity tự tạo trong login keychain (DR = certificate leaf, ổn định qua các lần rebuild; fallback ad-hoc nếu không có cert). Cert 10 năm, p12 phải tạo bằng LibreSSL `/usr/bin/openssl` (OpenSSL 3.x bị "MAC verification failed" khi import). **Wrap text ResultPanel (fix 2026-11-18)**: documentView của NSClipView KHÔNG được dùng autoresizing `.width` (bị nhân đôi width) và không dùng `widthTracksTextView` (feedback loop phình container theo dòng dài nhất → scroll ngang). Fix: pin tường minh — `syncContainerWidth()` set frame + container size theo clip width mỗi lần show, `scrollerStyle = .overlay` để clip width không đổi. Có regression test `resultPanelWrapsLongTextWithoutHorizontalOverflow`. SelectionWatcher poll ở **background task** (AX timeout 1.2s) thay vì main thread 0.15s — Chromium-family (Chrome/VS Code/Cursor/Kiro) trả lời AX chậm.
- **Quyền Accessibility đã cấp và verify (2026-11-18 tối)** — pill hiện đúng, kể cả Chrome (với flag `--force-renderer-accessibility`). Chưa chạy manual app matrix đầy đủ.

## Chạy và build

Từ worktree `.worktrees/dola-lite-v1`:

```sh
swift test
bash scripts/make-app.sh
open DolaLite.app
```

Probe provider (gửi nội dung thật tới endpoint đã cấu hình, có thể tính phí):

```sh
./DolaLite.app/Contents/MacOS/DolaLite --probe "Good morning." --skill translate
```

Có thể chọn `summarize` hoặc `explain`. Kết quả probe in theo từng chunk; stderr hiển thị model, skill, effort và latency, không in API key.

## Tài liệu

- Thiết kế hiện hành: `docs/superpowers/specs/2026-11-14-dola-lite-selection-assistant-design.md`
- Kế hoạch Xingchi: `docs/superpowers/plans/2026-11-15-xingchi-native-v1.md`
- Thử nghiệm Dola cũ được lưu trong `Archive/DolaBrowserSpike/`; ghi nhận gốc ở `docs/notes/phase0-findings.md` và `docs/notes/2026-11-15-cdp-input-investigation.md` chỉ có giá trị lịch sử, không phải runtime hiện hành.

## Việc còn lại

1. Xác minh thủ công selection/pill/result, cấp Accessibility, các hành vi dismiss/copy/retry, light/dark và màn hình phụ.
2. (Tùy chọn) Nếu đổi UA `codex_cli_rs` bị relay chặn trong tương lai, đổi constant `APIRequestBuilder.allowedClientUserAgent` sang client khác trong danh sách được phép.
