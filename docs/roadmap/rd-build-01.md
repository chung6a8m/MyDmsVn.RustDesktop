# RD-BUILD-01 — Dung lượng build trên Windows

## Môi trường và cách đo

Baseline gốc là `6133b90e2c817ea5ce2497ad270654a1343a6a6a`. Chủ repo quan sát khoảng 19 GB trước khi xóa thủ công một phần `target`. Sau khi xóa chỉ còn khoảng 346 MiB dung lượng logic trong các thư mục được kiểm kê, gồm `rd-live`, `rd00b-backend`, `roadmap`, `artifacts` và `tmp`. Không còn `target/debug`. Mức 19 GB là ghi nhận lịch sử.

Ba lượt build test dùng cùng Windows x64, Rust/Cargo 1.100.1, cùng thư mục output và cùng lệnh. Xóa compiler output nhận diện được trong `debug` giữa các lượt, giữ nguyên registry cache và dữ liệu khác. Các số đo dùng kích thước logic của file path, gồm cả các đường dẫn hard link. Dung lượng trống của volume là số đo riêng.

```powershell
cargo test --workspace --locked --no-run --jobs 2 --message-format=json --color never
```

Cargo JSON xác định executable integration-test và kích thước được tính từ đúng danh sách đó. Inventory chạy `--list` và `--list --ignored` trên từng test harness, đối chiếu theo crate, target, tên ca và trạng thái ignore. Phép đo build lại thêm tạm một dòng comment vào `crates/desktop/src/app.rs` rồi khôi phục chính xác nội dung tệp. Bảng thời gian, dung lượng và kết quả Windows nằm trong PR của increment.

## Ánh xạ target desktop

| Target cũ | Target hiện hành | Bộ lọc cho tên cũ |
| --- | --- | --- |
| `catalog`, `pending_storage`, `print_flow`, `products`, `receipt_flow`, `receipt_storage`, `sales_flow`, `sales_storage` | `application` | `<target_cũ>::<tên_ca>` |
| `renderer_spike`, `shell`, `workspace_restore` | `ui` | `<target_cũ>::<tên_ca>` |
| `catalog_live`, `products_live`, `receipt_live`, `sales_live` | `live_host` | `<target_cũ>::<tên_ca>` |
| `recovery_flow` | `recovery_flow` | `<tên_ca>` |

`application`, `ui` và `live_host` dùng các module riêng tương ứng với tệp test cũ. Hai snapshot D3D12 giữ tên ảnh, thư mục và ngưỡng đối chiếu. `recovery_flow` giữ entry point riêng cho ca live replay sang tiến trình con cùng các ca mặc định về hàng rào ghi. Receipt và Sales vẫn gọi lại chính executable ở tiến trình con bằng tên ca đầy đủ với `--exact`. Các target của `api_client` và `client_core` giữ bộ lọc hiện tại.

Fixture Live Host/SQL dùng trạng thái riêng và điều kiện chạy được mô tả trong hướng dẫn harness. SQL và Host đều cần fixture localhost đang hoạt động, có quyền riêng cho mutation và Sales operator. Ca in yêu cầu Microsoft Print to PDF và opt-in riêng. Các record RD-02A đến RD-07 giữ lệnh của lần chạy lịch sử. [Lệnh hiện hành và điều kiện chạy live](../../scripts/live/README.md)
