# Bằng chứng RD-01B

Kiểm tra trên máy A, Windows 26H2 build 26300.9974 (Asia/Bangkok). Rust 1.100.1, target `x86_64-pc-windows-msvc`.

## Vòng đời workspace và nháp

- `client_core` gắn thao tác với origin HTTPS chính xác, deployment epoch đã xác thực, actor, workspace, tab, nháp và dòng. Tác vụ cũ được loại khi đổi phạm vi, đóng tab hoặc thay đổi dữ liệu của dòng. Đổi thứ tự dòng giữ định danh của dòng đang được tra cứu.
- Worker Tokio tồn tại cùng ứng dụng. UI nhận phản hồi qua hàng đợi có giới hạn và hiển thị bận hoặc lỗi lưu. Kiểm thử lưu lỗi xác nhận nội dung đang nhập vẫn còn và người dùng có thể thử lại. Ca mất mạng rồi có mạng kiểm tra số yêu cầu ghi nghiệp vụ vẫn bằng 0.
- SQLite giữ schema version và revision cục bộ, với giao dịch, kiểm tra revision và khóa theo đúng origin, epoch, actor. Đóng tab giữ nháp. Xóa nháp dùng hành động riêng. Nếu revision trên đĩa khác bản đang sửa, ứng dụng báo xung đột và giữ nội dung trong ô. Mốc này chưa có thao tác hợp nhất hoặc lưu thành bản sao. Kiểm thử tiêm lỗi trong giao dịch xác nhận nội dung và revision đã ghi trước đó còn nguyên sau khi mở lại.
- Bố cục có phiên bản độc lập. Khi tệp bị hỏng, ứng dụng mở bố cục mặc định và vẫn phục hồi nháp của đúng owner. Harness kiểm tra hoàn nguyên bố cục, đóng rồi mở lại tab và lịch sử Undo khi đổi actor dù ID tab trên đĩa trùng nhau. Ca Undo đã thất bại khi dùng chung ID widget giữa hai owner và đạt sau khi gắn ID với thế hệ workspace. Worker ghi xong các lệnh lưu đã nhận trước khi tắt bình thường. Cửa sổ đợi tránh thoát giữa lúc bố cục mới nhất còn chờ ghi.
- Bản executable có worker và phần hiển thị ở entry point. Kiểm thử giao diện cung cấp owner đã xác thực qua cổng tích hợp. RD-02A sẽ nối cổng này với phiên thực. Trước khi xác thực, ứng dụng chỉ hiện dữ liệu mẫu trong bộ nhớ.

## Kiểm tra

Các ca reducer ở [workspace.rs](../../crates/client_core/tests/workspace.rs) và các ca dùng SQLite thật trên đĩa, worker và renderer ở [workspace_restore.rs](../../crates/desktop/tests/ui/workspace_restore.rs).

| Lệnh | Kết quả |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | PASS, 44 ca. Trong đó có 5 ca workspace, 9 ca phục hồi và 2 ca đơn vị desktop mới. |
| `cargo build --workspace --release --locked --target x86_64-pc-windows-msvc` | PASS. SHA-256 của executable cục bộ `4faa6c82b4e67b6a2a692773ff44d5c54d371b4f800d835333d2e4f12cebc186`. |

[Desktop CI trên Windows](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46491737217) đạt trên commit ca73affe9a404e47d61914007ce23c1b073305d và xuất [artifact Windows](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46491737217/artifacts/15412013776).
