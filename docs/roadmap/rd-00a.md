# Bằng chứng RD-00A

Kiểm tra trên Windows 26H2, build 26300.9974, ngày 01/12/2026 (Asia/Bangkok). Base `04d6234`. Mã nguồn kiểm tra nằm trong commit thêm bản ghi này. Rust 1.100.1, target `x86_64-pc-windows-msvc`.

| Kiểm tra | Kết quả |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | PASS, 3 ca. Tab, Enter, Escape, mô phỏng IME, tương thích docking và ảnh wgpu. |
| `cargo tree --locked -i egui` | Một phiên bản egui 0.37.0. eframe, egui_extras và egui_kittest 0.37.0. egui_dock 0.22.0. |
| `cargo build --workspace --release --locked --target x86_64-pc-windows-msvc` | PASS. SHA-256 của executable cục bộ `387d7c97c183be1dbc91b281e348163ef15bb2aa256b4310d9183b01ffb77c7c`. |
| Workflow GitHub Actions | Đã cấu hình trên Windows. NOT_RUN trên runner từ xa tại mốc này. |

## Snapshot

Harness gọi cùng hàm render với ứng dụng. Ảnh sáng 640 × 320 ở scale 1.0, Noto Sans nhúng, adapter CPU Microsoft Basic Render Driver (Direct3D 12, driver 10.0.26100.9818). Bộ kiểm thử so khớp từng pixel trong cấu hình đã thử. Khi thêm nội dung tiếng Việt và nền toàn viewport, harness báo chênh lệch 94.955 pixel. Ảnh mới và diff đã được xem trước khi nhận [baseline](../../crates/desktop/tests/snapshots/renderer-spike.png). Các lần chạy sau khớp baseline.

Font lấy từ [Google Fonts](https://github.com/google/fonts/tree/2984c575fdce412ee02b2baaba67672b9a9434d8/ofl/notosans). SHA-256 `bfb7bb691513f12e734dc346c03a03f784912432d7e3fa8e56efcf906fe86b3d`. Giấy phép OFL đi kèm.

## Windows native

Cửa sổ debug và release mở thành công. Adapter native là NVIDIA GeForce RTX 3050 Laptop GPU, Vulkan, driver 616.92. Qua UI Automation trên bản debug, nhập Unicode “Cà phê sữa”, chuyển ô bằng Tab, nhập `12.3750`, xác nhận bằng Enter và dùng Escape để hoàn tác phần nhập tiếp. Cây accessibility xác nhận văn bản, số đã xác nhận và giá trị được phục hồi.

NOT_RUN cho xác nhận Enter trong composition của bộ gõ đang chạy trên Windows. Harness đã thử sự kiện preedit/commit mô phỏng. Lần thử phím qua công cụ điều khiển desktop trên release bị timeout trước khi đọc được kết quả.

## Bổ sung sau review

Harness tái hiện hai lỗi trước khi sửa. Giữ Enter xác nhận hai lần và chuyển ô sau preedit dang dở chặn Enter ở ô mới. Cả hai ca đạt sau khi giới hạn Enter ở lần nhấn đầu, đúng ô đang focus và gắn composition với ô đó. Harness cũng kiểm tra Alt/Shift+Enter. Chạy lại fmt, Clippy, bốn test, snapshot và build Windows đều đạt. SHA-256 của executable sau lần sửa này là `2c0790632b56f68430b05c488e5058d52b528268b8e3cac7ff132f81002c2353`.
