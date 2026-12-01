# Harness kiểm thử Host/SQL cô lập

Harness dùng PowerShell 7.4 trở lên trên Windows và .NET SDK 10. Mã nguồn ở đây được khôi phục từ `target/rd-live` trong RD-BUILD-01A. Các lệnh và kết quả ở hồ sơ roadmap cũ mô tả những phiên chạy tại thời điểm ghi nhận.

## Chuẩn bị

- Đặt `RD_LIVE_BACKEND_DIR` thành đường dẫn tuyệt đối đến nguồn MyDmsVn-Vps tại commit `489c74df3fdee0cad5b31b74dbf5c527e3b53fe5`. Có thể dùng checkout sạch ở commit đó hoặc giải nén `git archive` của commit và giữ tệp tar gốc tên `source.tar` cạnh cây nguồn. Đặt bản nguồn này ngoài output Cargo và giữ các tệp giải nén nguyên vẹn.
- Build Host bằng SDK 10 từ `scripts/live` để dùng cấu hình SDK ở đây. Harness đọc DLL ở `bin/Release/net10.0` của thư mục dự án Host. Các cờ build giữ theo [bằng chứng RD-00B](../../docs/roadmap/rd-00b.md).
- Cần Docker Desktop với context Linux cục bộ `desktop-linux`, image SQL Server đã có trong cache đúng ID được ghim trong `fixture.ps1`, OpenSSL và chứng chỉ .NET HTTPS phát triển đã được Windows tin cậy. Harness bind SQL và HTTPS vào loopback, dùng chứng chỉ SQL riêng cho mỗi fixture và kiểm tra container, hostname, schema và quyền runtime trước khi dùng.
- State, thông tin đăng nhập và log riêng nằm trong `$env:LOCALAPPDATA\MyDmsVn\rd-live\private`, với ACL dành cho người chạy. Output .NET của provisioner nằm trong `$env:LOCALAPPDATA\MyDmsVn\rd-live\dotnet`. Có thể lưu bằng chứng đã loại thông tin nhạy cảm ở thư mục `evidence` cạnh `private`. Giữ thông tin đăng nhập, cấu hình kết nối, raw log và TLS private key trong thư mục riêng.

## Lệnh từ thư mục gốc repo

```powershell
$env:RD_LIVE_BACKEND_DIR = 'C:\duong-dan-tuyet-doi\rd-live-backend'
$hostProject = Join-Path $env:RD_LIVE_BACKEND_DIR 'src/MyDmsVn.Server.AspNetCoreHost/MyDmsVn.Server.AspNetCoreHost.csproj'
Push-Location scripts/live
try {
    dotnet build $hostProject -p:Vps04Server=true -p:Vps06bMediator=true -c Release -f net10.0
    if ($LASTEXITCODE -ne 0) { throw 'Build Host thất bại.' }
} finally {
    Pop-Location
}

pwsh -NoProfile -File scripts/live/fixture.ps1 Start
pwsh -NoProfile -File scripts/live/fixture.ps1 Check
pwsh -NoProfile -File scripts/live/test.ps1 test -p api_client --locked --lib auth::live_tests::live_host_sql_login_rotation_logout_and_current_permissions -- --ignored --exact
pwsh -NoProfile -File scripts/live/fixture.ps1 Stats
pwsh -NoProfile -File scripts/live/fixture.ps1 Stop
```

`Start` cấp một SQL container và database dùng một lần, seed dữ liệu cùng người dùng thử nghiệm, rồi khởi động Host. `Check` xác minh container và tiến trình đã đăng ký cùng health qua HTTPS. `Stop` xác minh quyền sở hữu container, dừng fixture và xóa các tệp cấu hình riêng đã nhận diện. Nếu `Start` lỗi sau khi ghi state, dùng `Stop` với cùng đường dẫn backend. Nếu lỗi xảy ra trước khi ghi state, kiểm tra thư mục riêng để xử lý tệp còn lại trước khi chạy lại.

`test.ps1` đối chiếu origin và ID container trong cấu hình riêng với state hiện hành. Launcher kiểm tra SQL container, quyền sở hữu cổng HTTPS và health của Host trước khi truyền cấu hình vào môi trường tiến trình Cargo con. Các test liên quan vẫn yêu cầu điều kiện riêng trước khi chạy với `--ignored`.

- Ca ghi dữ liệu dùng `RD_LIVE_ALLOW_MUTATION=isolated-rust-desktop-only`.
- Ca Sales chứng nhận thao tác chưa gửi còn dùng `RD_LIVE_ALLOW_OPERATOR=isolated-sales-no-dispatch-only`. Fixture thực hiện hành động này qua operator SQL riêng.
- Ca in thử yêu cầu `RD_LIVE_ALLOW_PRINT=isolated-microsoft-pdf-only` và máy in Microsoft Print to PDF.

`Stats -OperationId <guid>` giới hạn thống kê journal ở một operation của writer. `Test-LiveHarness.ps1` kiểm tra cấu hình và mapping biến môi trường bằng dữ liệu tổng hợp, không cần Host/Docker/SQL.

## Chọn ca sau RD-BUILD-01B

`test.ps1` đặt mặc định một thread cho libtest vì các ca live có thể dùng chung tài khoản và dữ liệu seed. Chọn từng ca với fixture mới khi ca cần dữ liệu seed nguyên vẹn. Dùng `cargo test … -- --list --ignored --exact <tên_đầy_đủ>` để xác nhận bộ lọc tìm thấy đúng một ca trước khi gọi launcher.

| Nhóm | Cargo selector | Tên libtest với `--exact` |
| --- | --- | --- |
| Session | `-p api_client --lib` | `auth::live_tests::live_host_sql_login_rotation_logout_and_current_permissions` |
| Recovery | `-p mydmsvn-desktop --test recovery_flow` | `live_sql_committed_lost_ack_survives_client_process_restart` |
| Products | `-p mydmsvn-desktop --test live_host` | `products_live::live_products_use_catalog_wire_and_keep_lost_write_fenced_after_readback` |
| Catalog | `-p mydmsvn-desktop --test live_host` | `catalog_live::live_catalog_crud_and_ambiguous_customer_readback_keep_entity_scope` |
| Receipt | `-p mydmsvn-desktop --test live_host` | `receipt_live::live_receipt_lifecycle_conflict_and_post_recovery` |
| Sales recovery | `-p mydmsvn-desktop --test live_host` | `sales_live::live_sales_keeps_line_identity_and_recovers_post_after_actor_switch` |
| Sales operator | `-p mydmsvn-desktop --test live_host` | `sales_live::live_web5_sales_not_observed_requires_certification_review_and_a_new_action` |
| In thử | `-p mydmsvn-desktop --lib` | `printing_runtime::tests::live_prints_only_authorized_receipt_and_sale_and_produces_multipage_sample` |

```powershell
$case = 'receipt_live::live_receipt_lifecycle_conflict_and_post_recovery'
cargo test -p mydmsvn-desktop --test live_host --locked -- --list --ignored --exact $case
$env:RD_LIVE_ALLOW_MUTATION = 'isolated-rust-desktop-only'
pwsh -NoProfile -File scripts/live/test.ps1 test -p mydmsvn-desktop --test live_host --locked $case -- --ignored --exact --nocapture
```
