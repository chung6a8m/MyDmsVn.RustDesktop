# Build và dung lượng trên Windows

## Build và chẩn đoán

Dùng PowerShell 7.3+, Rustup và công cụ MSVC x64 từ thư mục gốc repo.

```powershell
cargo run --locked -p mydmsvn-desktop
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Profile mặc định của development dùng debug = 0 và tắt incremental. MSVC vẫn có thể tạo PDB từ thông tin của linker. Profile test kế thừa các thiết lập này từ dev, gồm cả debug assertions và overflow checks. Việc tắt incremental có thể làm lượt biên dịch lại sau sửa mã chậm hơn. Dùng profile riêng khi cần đầy đủ debug symbols và incremental.

```powershell
cargo run --locked -p mydmsvn-desktop --profile dev-diagnostic
cargo test --locked -p client_core --test recovery --profile dev-diagnostic
```

Bình thường hai profile dev/test dùng nhánh `debug/` của build output, còn profile chẩn đoán dùng `dev-diagnostic/`. Release đóng gói Windows x64 có thư mục riêng theo target triple. Có thể tải artifact Desktop CI để dùng thử mà không cần build tại máy. [Quy trình tải, kiểm gói và chạy executable](windows-release.md)

## Đường dẫn Cargo và công cụ dung lượng

Chạy công cụ từ checkout cần kiểm tra và dùng đúng profile, target cùng override của lệnh build. Công cụ dùng Cargo metadata để lấy `target_directory` và `build_directory` hiệu lực, kể cả khi dùng cấu hình Cargo hoặc các biến `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR` và `CARGO_BUILD_BUILD_DIR`. Cargo 1.100.1 cung cấp cả hai trường metadata. Với target triple truyền qua `--target` hoặc cấu hình `build.target`, truyền cùng triple cho `-Target` để chọn đúng nhánh output. Có thể bỏ `-Target` khi `CARGO_BUILD_TARGET` đã chứa đúng một triple. Khi dùng `--target-dir` ở dòng lệnh build, truyền cùng đường dẫn cho lần đo bằng biến môi trường trong phiên đo.

```powershell
./scripts/Measure-BuildStorage.ps1 -Profile test
./scripts/Measure-BuildStorage.ps1 -Profile release -Target x86_64-pc-windows-msvc
$plan = ./scripts/Clean-BuildStorage.ps1 -Profile test
$plan.Candidates | Format-Table Path, Bytes
./scripts/Clean-BuildStorage.ps1 -Profile test -Apply -WhatIf
# Sau khi xem đúng phạm vi và đóng build/IDE đang dùng cache
./scripts/Clean-BuildStorage.ps1 -Profile test -Apply
```

Báo cáo dùng tổng byte logic của tệp. Byte dự kiến xóa có thể khác thay đổi dung lượng trống của volume do allocation, nén, hard link và hoạt động khác trên máy. Mọi cảnh báo chỉ phục vụ theo dõi dung lượng. Khi thấy mục bị bỏ qua hoặc lỗi đọc, xem dung lượng tương ứng là chưa đầy đủ.

Sau khi xóa tay một phần cache, dùng preview theo profile rồi dọn compiler output nhận diện được nếu Cargo báo thiếu artifact. Chạy lại workload để tái tạo đầu ra. Giữ dữ liệu chạy thử, nháp, SQLite/sidecar, backup và bằng chứng ở vị trí riêng. Dữ liệu của ứng dụng nằm dưới `%LOCALAPPDATA%\MyDmsVn\data`.

Nếu dùng worktree, đặt output riêng cho từng checkout hoặc ghi rõ các checkout cùng dùng chung một thư mục để tránh dọn trong khi checkout khác đang build. Kiểm tra `.cargo/config.toml`, các biến cấu hình Cargo và thiết lập `rust-analyzer.cargo.targetDir` trước khi dọn. Khi IDE dùng target riêng, đo và quản lý thư mục đó như một output riêng. Đóng Rust Analyzer và các build đang hoạt động trước khi thực thi cleanup. Tránh để log hoặc bằng chứng dưới đường dẫn output có thể dọn.

## Live Host/SQL

Mã launcher và fixture tái sử dụng được theo dõi ở `scripts/live/`. Giữ cấu hình/credentials, dữ liệu và bằng chứng local ngoài build output. Các lệnh trong bằng chứng RD-02A đến RD-07 mô tả layout tại thời điểm chạy. Xem hướng dẫn harness để chuẩn bị điều kiện cô lập và quyền cho lượt chạy mới. [Live harness](../../scripts/live/README.md)

## Chọn integration test desktop

```powershell
cargo test --locked -p mydmsvn-desktop --test application -- receipt_storage::
cargo test --locked -p mydmsvn-desktop --test ui -- snapshot_on_d3d12
cargo test --locked -p mydmsvn-desktop --test recovery_flow
```

Với `--exact`, dùng tên module kèm tên ca, ví dụ `shell::shell_snapshot_on_d3d12_software_adapter`. Xem ánh xạ các target cũ và cách đo của increment. [RD-BUILD-01](../roadmap/rd-build-01.md)

## Ngưỡng theo dõi

Lượt build test sạch với profile nhẹ ở 01A dùng 2,52 GiB logic. Bắt đầu với cảnh báo 6 GiB tổng output để có chỗ cho profile chẩn đoán, gói phát hành cục bộ hoặc output IDE. Hai ngưỡng sau dùng để xem lại dung lượng đang chiếm và dự phòng trước workload lớn. Điều chỉnh theo các profile và output thực tế đang giữ.

```powershell
./scripts/Measure-BuildStorage.ps1 -Profile test -WarningBytes 6GB -MinimumFreeBytes 25GB
```
