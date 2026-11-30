# Bằng chứng RD-02B

Kiểm tra trên máy A, Windows 26H2 build 26300.9974 (Asia/Bangkok), Rust 1.100.1. Fixture HTTPS Host .NET 10 từ commit `489c74df3fdee0cad5b31b74dbf5c527e3b53fe5`, SQL Server 2022 schema 13, WEB5 và Desktop API bật, WEB6 tắt.

## Host COMMIT, mất ACK, khởi động lại

```powershell
$env:RD_LIVE_ALLOW_MUTATION = 'isolated-rust-desktop-only'
pwsh -NoProfile -File target/rd-live/test.ps1 test -p mydmsvn-desktop --test recovery_flow --locked live_sql_committed_lost_ack_survives_client_process_restart -- --ignored --exact --nocapture
pwsh -NoProfile -File target/rd-live/fixture.ps1 Stats -OperationId 047c5966-0130-4d10-82e9-4cf3fecf435b
```

Client lưu operation `047c5966-0130-4d10-82e9-4cf3fecf435b` rồi gửi một lần tạo phiếu nhập. Adapter kiểm thử nhận ACK thật từ Host sau COMMIT và bỏ ACK trước khi chuyển kết quả cho bộ điều phối ghi. Trạng thái cục bộ giữ UNKNOWN. Tiến trình client thứ hai đăng nhập lại, đọc đúng pending từ SQLite, gọi WEB5 resolution với epoch và fingerprint gốc, nhận COMMITTED cho phiếu `2`, rồi kết thúc theo dõi. Tiến trình thứ hai chỉ thực hiện auth và GET đối soát. Oracle SQL ghi nhận journal của operation gốc đúng một dòng, tăng từ 1 lên 2 trong fixture. Hai kho thử nghiệm giữ nguyên số dư và ledger vì ca này tạo nháp máy chủ.

## Khóa ghi và điều kiện đối soát

- SQLite dành riêng cho pending giữ một slot ghi trên máy, độc lập với tệp bố cục. Giao dịch giữ chỗ trước dispatch, đối chiếu đầy đủ bản ghi khi giải phóng, và ngăn hai tiến trình ghi đồng thời. Actor hoặc epoch khác chỉ thấy khóa ghi, không thấy định danh thao tác.
- Bộ kiểm thử so canonical bytes và SHA-256 với 24 vector đã ghim. WEB4 gửi hai header protocol trên lệnh ghi. WEB4 status và WEB5 resolution dùng epoch và fingerprint đã lưu.
- COMMITTED cần kết quả nguyên gốc đúng loại chứng từ, đúng trạng thái và nhận diện đúng operation. Panel cho mở kết quả gốc đã được cấp quyền. Với bản ghi liên kết nháp, khóa ghi chờ cập nhật bền vững vào nháp ở luồng phiếu nhập RD-05. Chứng nhận NOT_EXECUTED chỉ đi tiếp sau khi thấy baseline được cấp quyền, người dùng xác nhận và snapshot tải lại vẫn khớp. Tạo ý định mới là thao tác riêng.
- 404 NotObserved, đổi epoch, phản hồi không hợp lệ và mất kết nối giữ UNKNOWN. Readback Catalog/Security dùng các GET hiện hành được phép. Kể cả dữ liệu quan sát trùng kỳ vọng, READBACK_OBSERVED giữ khóa ghi. Luồng sản phẩm, kho và khách dùng đường này ở RD-03/RD-04.
- Ca operator phát hành terminal trên Host/SQL có trạng thái NOT_RUN. Các nhánh certificate, expired/unavailable và sai định danh đã chạy với bộ mẫu và TLS loopback. WEB6 giữ mặc định tắt.

## Kiểm tra workspace

| Lệnh | Kết quả |
| --- | --- |
| `cargo fmt --all -- --check` | PASS |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | PASS |
| `cargo test --workspace --locked` | PASS, 83 ca. Hai ca Host/SQL opt-in đã chạy riêng ở các mốc tương ứng. |
| `cargo build --workspace --release --locked --target x86_64-pc-windows-msvc` | PASS. SHA-256 của executable cục bộ `ebc14eec0c1f4fee42ece92c0425b7dc99aa1e6d2f9cb2fce006d08336ced3c2`. |

Transport chỉ nhận GET/HEAD qua lối đọc. Lối ghi của ứng dụng nhận permit một lần từ SQLite adapter sau khi giao dịch giữ slot thành công. Kiểm thử TLS xác nhận lối đọc không phát request ghi hoặc refresh khi bị truyền method ghi, và permit đã dùng vẫn giữ khóa khi có lần gọi lặp.

Windows CI đạt cho commit `07349af`. [Lần chạy](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46496644425) · [Gói Windows x64](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions/runs/46496644425/artifacts/15414513785)
