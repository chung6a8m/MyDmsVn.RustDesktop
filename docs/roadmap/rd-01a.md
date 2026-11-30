# Bằng chứng RD-01A

Kiểm tra trên máy A, Windows 26H2 build 26300.9974 ngày 01/12/2026 (Asia/Bangkok). Rust 1.100.1, target `x86_64-pc-windows-msvc`.

| Kiểm tra | Kết quả |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | PASS, 28 ca gồm 11 hợp đồng, 4 renderer spike và 13 shell. |
| `cargo tree --locked -i egui` | Một phiên bản egui 0.37.0. egui_dock 0.22.0 là dependency chạy của desktop. |
| `cargo build --workspace --release --locked --target x86_64-pc-windows-msvc` | PASS. SHA-256 của executable `a45a8d6d47faa0047dda5a9e3c0e08f83e51550255b9f250d0e907a6e2d80177`. |

Harness chạy cùng hàm render với ứng dụng. Các ca kiểm tra mở tab bằng bàn phím, tab trùng tên có ID khác nhau, phục hồi ô đang nhập khi chuyển tab, đóng đúng tab khi focus ở vùng khác, cuộn đến dòng chưa hiện, di chuyển tab và thay đổi kích thước bằng menu và chuột. Ca mô phỏng preedit/commit kiểm tra Enter không xác nhận ô trong lúc composition và không chạy nút thao tác mẫu. Tab và Escape giữ focus và nội dung đã nhập trong lúc composition. Thanh phân vùng của egui_dock được nhận diện theo role `Splitter`. Menu có nút mở rộng và thu hẹp mang tên truy cập tiếng Việt.

Đã xem và so khớp từng pixel của [snapshot shell](../../crates/desktop/tests/snapshots/workspace-shell.png) với viewport sáng 960 × 600, scale 1.0, Noto Sans nhúng và adapter CPU Microsoft Basic Render Driver (Direct3D 12, driver 10.0.26100.9818). Snapshot RD-00A tiếp tục đạt.

## Windows native

Trên bản release trước cập nhật điều phối focus (SHA-256 `bca275bc8e3e1072da5f00c235df49ff4188baeda418c71b17e17892dce5d3d0`), adapter NVIDIA GeForce RTX 3050 Laptop GPU dùng Vulkan, driver 616.92. F6, Enter, bốn lần Tab rồi Enter mở Phiếu nhập và đặt focus vào ô đầu. UniKeyNT 4.6.2.0 ở chế độ Telex nhận chuỗi phím `t i e e n g s` thành “tiếng”. Enter chuyển sang số lượng và bộ đếm thao tác mẫu vẫn bằng 0. Nhập `12.3750`, mở Danh mục hàng hóa bằng bàn phím rồi dùng Ctrl+Tab. Khi quay lại Phiếu nhập, hai giá trị và focus ở ô số lượng vẫn được giữ.

Bản release cuối cũng mở Phiếu nhập từ bàn phím và đặt focus đúng ô đầu. Công cụ điều khiển Windows không trả kết quả của lần gõ Telex lặp lại trên SHA cuối. Windows OS IME preedit qua sự kiện native có trạng thái NOT_RUN. Bộ gõ UniKey chạy thật trong smoke. Harness cung cấp riêng bằng chứng về các sự kiện IME preedit và commit.

## Đóng gói Windows

Đã chạy bước PowerShell của workflow trên máy A, giải nén ZIP và đối chiếu checksum ngoài của ZIP cùng SHA-256 bên trong cho executable, giấy phép Noto Sans OFL và `COMMIT.txt`. Lần chạy thử dùng SHA của HEAD làm đầu vào cho script trong khi thay đổi RD-01A đang ở workspace. Workflow dùng SHA của lượt build và tải cặp ZIP và tệp `.sha256` lên GitHub Actions. Workflow [Desktop CI trên Windows](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46487769245) đạt toàn bộ bước trên commit `54de0c67d32895cda6e6c4f33be97d698aa691b1`. Đã tải [artifact](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46487769245/artifacts/15411651186) và đối chiếu COMMIT.txt cùng tất cả checksum. SHA-256 của ZIP hosted là `077e278ebdaeadffd56551fc5132569c60661621a84eab00482fdb220259f906`.
