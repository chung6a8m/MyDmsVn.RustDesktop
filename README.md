# MyDmsVn.RustDesktop

Desktop client Rust cho hệ thống MyDmsVn, dùng **egui/eframe + wgpu**, **egui_dock** và backend **ASP.NET Core của MyDmsVn-Vps**.

Thiết kế và roadmap được Owner chấp thuận ngày **01/12/2026 (Asia/Bangkok)**. Trạng thái hiện hành chỉ được quản lý tại [roadmap index](docs/roadmap/README.md).

## Đọc trước khi triển khai

1. [Thiết kế đã duyệt](docs/superpowers/specs/2026-12-01-rust-desktop-design.md): lựa chọn công nghệ, ranh giới trách nhiệm, contract backend và các quyết định cần giữ.
2. [Roadmap và trạng thái](docs/roadmap/README.md): thứ tự, phụ thuộc và trạng thái của từng increment.
3. [Kế hoạch triển khai theo increment](docs/superpowers/plans/2026-12-01-rust-desktop-roadmap.md): phạm vi, đường dẫn dự kiến, bước thực hiện và điều kiện hoàn tất.

## Định hướng đã chọn

- Windows là nền tảng đầu tiên; giao diện egui, renderer chính wgpu.
- Docking có ngay ở RD-01A; RD-01B lưu/khôi phục workspace và nháp.
- `egui_kittest` có từ executable đầu tiên ở RD-00A; tăng tự động hóa bằng kiểm thử hành vi và snapshot có kiểm soát.
- Khi mất mạng, tiếp tục nhập và lưu **nháp cục bộ**. Lưu nháp lên server và chốt chứng từ cần kết nối, phiên/quyền hiện hành và thao tác của người dùng.
- ASP.NET Core giữ nghiệp vụ, xác thực/phân quyền, transaction, tồn kho và giá vốn. RustDesktop là client riêng, không thay thế sản phẩm net48 đang có trong MyDmsVn-Vps.
- Tổ chức theo feature và luồng State/Message/Effect, với ba crate dự kiến: `desktop`, `client_core`, `api_client`.

## Backend tham chiếu

- Repository: [chung6a8m/MyDmsVn-Vps](https://github.com/chung6a8m/MyDmsVn-Vps).
- Host: [src/MyDmsVn.Server.AspNetCoreHost](https://github.com/chung6a8m/MyDmsVn-Vps/tree/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/src/MyDmsVn.Server.AspNetCoreHost).
- Baseline đã đối chiếu: [`489c74df3fdee0cad5b31b74dbf5c527e3b53fe5`](https://github.com/chung6a8m/MyDmsVn-Vps/commit/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5); `main` được kiểm tra lại ngày 01/12/2026 vẫn ở SHA này.

RD-00B ghim snapshot OpenAPI, corpus và bộ kiểm thử hợp đồng Rust tại [backend baseline](contracts/backend-baseline.json). Không yêu cầu máy người dùng có sibling checkout của backend hoặc truy cập OpenAPI trong Production.

## Chạy trên Windows

```powershell
cargo run --locked -p mydmsvn-desktop
cargo test --workspace --locked
```

Rustup dùng phiên bản ở `rust-toolchain.toml`. Build cần toolchain MSVC cho Windows. Bằng chứng build, thử cửa sổ native và snapshot được ghi trong roadmap.

[Tải và kiểm gói Windows, sao lưu dữ liệu và xử lý nâng cấp](docs/operations/windows-release.md).

[Đo dung lượng build, dọn compiler output và bật profile chẩn đoán](docs/operations/windows-build-storage.md).
