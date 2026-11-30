# Bằng chứng RD-02A

Kiểm tra trên máy A, Windows 26H2 build 26300.9974 (Asia/Bangkok). Rust 1.100.1, reqwest 0.13.5, TLS native Windows. Ứng dụng dùng cùng runtime Tokio với worker lưu trữ.

## Phiên trên Host/SQL

Fixture dùng Host .NET 10 đúng commit `489c74df3fdee0cad5b31b74dbf5c527e3b53fe5`, profile WEB5, Desktop API bật, WEB6 tắt, SQL Server 2022 schema 13. Host phục vụ HTTPS loopback với chứng chỉ được tin cậy. SQL nằm trong container cô lập trên máy A. Tài khoản thử nghiệm được cấp riêng cho fixture và chỉ truyền qua môi trường tiến trình con.

```powershell
pwsh -NoProfile -File target/rd-live/test.ps1 test -p api_client --locked --lib live_host_sql_login_rotation_logout_and_current_permissions -- --ignored
```

Ca live đạt. Đăng nhập thành công, kiểm tra actor từ `/auth/me` và deployment epoch từ WEB5 context, rồi đọc phiếu nhập bằng quyền hiện hành. Refresh xoay refresh cookie, giữ phạm vi và cho phép đọc tiếp. Sau logout, client bỏ thế hệ cũ trước khi gửi. Host trả 401 cho cả bearer và refresh cookie cũ. Tài khoản thứ hai đăng nhập thành công và nhận HTTP 403 khi đọc phiếu nhập. Oracle sau ca kiểm tra ghi nhận 0 operation journal và 0 dòng ledger. Bằng chứng và lỗi sử dụng mã trạng thái đã lọc, credential và cookie không xuất hiện trong log.

## Client và giao diện

Auth POST gửi Origin chính xác và `X-Requested-With: XMLHttpRequest`. Cookie đính kèm theo các endpoint auth cần cookie, Bearer dùng cho endpoint được bảo vệ. Transport tắt redirect và retry. Bộ điều phối tuần tự hóa auth và kiểm tra thế hệ trước và sau I/O. Mất phản hồi refresh khiến phiên cần xác thực lại. Khi cùng owner đăng nhập lại, phần đang sửa giữ nguyên và không gửi khi kết nối trở lại.

Harness chạy panel native và kiểm tra mật khẩu được che trong cây accessibility và lớp chữ dùng để render, HTTP origin bị từ chối và không tạo tệp nháp. Harness kiểm tra giữ ô đang sửa qua mất phiên, đăng nhập lại cùng owner và cách ly khi chuyển tài khoản. Sau khi xác thực bằng epoch mới, bản nháp chưa lưu vẫn ở workspace cũ trong chế độ cục bộ cho đến khi lưu xong hoặc người dùng xác nhận bỏ phần chưa lưu. Các phiên Legacy không chia sẻ tab mẫu với nhau. Ca redirect HTTPS và mất phản hồi được kiểm riêng qua endpoint thử nghiệm.

## Kiểm tra workspace

| Lệnh | Kết quả |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | PASS, 56 ca. Tám ca TLS loopback kiểm tra redirect, cookie, lỗi refresh và phiên đồng thời. Một ca Host/SQL opt-in đã chạy riêng và đạt. |
| `cargo build --workspace --release --locked --target x86_64-pc-windows-msvc` | PASS. SHA-256 của executable cục bộ `d3a12e73c746d08f33c1abc40a9e0ceb2898a4ad217e6ecf3855554f7ab717c4`. |

[Desktop CI trên Windows](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46493752196) đạt và xuất [artifact](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46493752196/artifacts/15413702091).
