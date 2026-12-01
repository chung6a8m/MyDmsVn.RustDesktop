# RD-00B · Bằng chứng hợp đồng backend

Kiểm tra trên Windows 26H2, build 26300.9974, ngày 01/12/2026 (Asia/Bangkok). Rust 1.100.1, .NET SDK 10.0.404. Nguồn Host là commit [489c74df3fdee0cad5b31b74dbf5c527e3b53fe5](https://github.com/chung6a8m/MyDmsVn-Vps/tree/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5).

| Bằng chứng | Kết quả |
| --- | --- |
| [Baseline](../../contracts/backend-baseline.json) | SHA-256 và nguồn theo từng tệp cho 166 fixture, snapshot và bản đồ; 87 nguồn Host, handler, test và net48 được ghi hash riêng. |
| [OpenAPI v1-native](../../contracts/openapi/v1-native.json) | GET Development trả 200, Production trả 404. Snapshot là nội dung response Development, gồm đủ 57 cặp verb/path. SHA-256 `d4ee67eb58b265bf8161efa581e3ff8b480286f7eddcc7ba409c9e572263b279`. |
| [Bản đồ API](../../contracts/endpoint-map.json) và [ma trận profile](../../contracts/profiles.json) | Nguồn route, quyền, header, body, envelope và phạm vi journal theo từng endpoint. Profile được cấu hình tường minh và giữ nguyên khi gặp 404. |
| [Bộ test Rust](../../crates/api_client/tests/contract_fixtures.rs) | 11 kiểm thử fixture, gồm 24 vector độc lập WEB4, 30 kết quả WEB5, mẫu WEB6, round trip DTO và các trường hợp phải từ chối. Chạy trực tiếp từ corpus trong repository. |
| [Transcript tương thích Catalog/Security](../../contracts/fixtures/native/net48-catalog-security-transcript.json) | 56 response từ corpus net48 đã đóng băng ở backend. Giữ status, `Content-Type`, `X-Correlation-ID`, `Cache-Control` và body JSON đã giải mã. |

## Cách kiểm tra

Trích commit bằng `git archive` vào thư mục build được bỏ qua. Build `MyDmsVn.Server.AspNetCoreHost.csproj` từ thư mục Host với `-p:Vps04Server=true -p:Vps06bMediator=true -c Release -f net10.0`.

Lấy snapshot qua Kestrel loopback, sử dụng cấu hình SQL-free trong `Vps10OpenApiAndFeatureGateTests`. Harness gọi `AddVps10NativeApi`, `NativeEndpointRoutes.Map`, `MapNativeOpenApi` và `MapFallback` cho Development và Production. Gửi `Host: contract.invalid` để `servers.url` có giá trị lặp lại và lưu nguyên bytes HTTP Development. Tắt theo chuyển hướng trong harness. Luồng kiểm tra này chỉ quan sát route OpenAPI.

Chạy các test pinned Host với bộ lọc `FullyQualifiedName~Vps10OpenApiAndFeatureGateTests|FullyQualifiedName~Vps10CanonicalOperationTests|FullyQualifiedName~Vps10SecurityTests`. Kết quả 71 PASS, 0 fail, 0 skip. Các test kiểm tra routing, allowlist, feature gate và canonicalization qua Host kiểm thử. Host/SQL session, thao tác ghi thực, mất ACK và phục hồi thuộc các mốc tiếp theo và có trạng thái `NOT_RUN` ở RD-00B.

`cargo test -p api_client --test contract_fixtures --locked` chạy corpus native và WEB2–WEB6. Kiểm tra byte và SHA của từng fixture, ID chuỗi vượt `2^53`, i32 JSON của danh mục/người dùng, revision i64 JSON, ngày hợp lệ, thời điểm UTC Z và scale theo từng trường. Trường version/cursor được giữ nguyên. Canonicalization WEB4 tạo riêng bản version Base64 chuẩn và decimal có bốn chữ số lẻ để băm. Deployment epoch nằm trong định danh và header của operation, ngoài nội dung fingerprint.
