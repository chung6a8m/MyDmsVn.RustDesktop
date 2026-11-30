# MyDmsVn.RustDesktop — Thiết kế nền tảng đã duyệt

**Ngày:** 01/12/2026 (Asia/Bangkok).  
**Trạng thái thiết kế:** APPROVED — Owner đã đồng ý với phương án và yêu cầu tạo roadmap, commit vào repository.  
**Trạng thái triển khai:** chỉ đọc tại [roadmap index](../../roadmap/README.md).  
**Kế hoạch:** [roadmap thực hiện](../plans/2026-12-01-rust-desktop-roadmap.md).

## 1. Mục tiêu và phương án đã chọn

Tạo desktop client Rust cho công việc SME của MyDmsVn, ưu tiên nhập liệu bằng bàn phím, grid/lookup, workspace docking và khôi phục công việc. ASP.NET Core tiếp tục là nơi xác nhận nghiệp vụ, quyền, transaction, cấp số chứng từ, tồn kho và giá vốn.

| Phương án đã xem xét | Đánh đổi | Lựa chọn |
| --- | --- | --- |
| Trực tuyến hoàn toàn | Ít dữ liệu cục bộ; khó giữ công việc đang nhập khi mất kết nối | Không chọn |
| Ưu tiên kết nối, có nháp cục bộ | Cần lưu nháp và quản lý thao tác chưa rõ kết quả; nghiệp vụ vẫn tập trung | **Chọn** |
| Xác nhận nghiệp vụ offline rồi đồng bộ | Phải giải quyết cấp số, tồn kho, quyền offline và xung đột | Ngoài baseline |
| egui với Glow | Khả năng binary gọn hơn; snapshot kittest dùng đường render khác | Phương án dự phòng chỉ khi có nhu cầu phần cứng đã chứng minh |
| egui với wgpu | Gần đường render snapshot; cần kiểm tra adapter/driver và chi phí build/binary | **Chọn renderer chính** |

Owner yêu cầu docking ngay ở RD-01 và egui_kittest ngay từ đầu. RD-01 được tách thành RD-01A (docked shell) và RD-01B (workspace lifecycle). Test harness bắt đầu tại RD-00A.

## 2. Phạm vi sản phẩm

- Nền tảng đầu tiên: Windows desktop; chưa cam kết Linux/macOS client hoặc một phiên bản Windows/GPU tối thiểu chưa được kiểm chứng. RD-00A ghi rõ ma trận hỗ trợ dựa trên các bản thực chạy.
- Luồng nghiệp vụ đầu: hàng hóa, kho, khách hàng, nhập hàng; tiếp đó Sales, in và vận hành.
- Giao diện compact, bàn phím thuận tiện; density/font được tập trung trong UI foundations, không hardcode kích thước rải rác.
- Offline cho phép tiếp tục draft thuộc phiên làm việc hiện tại và lưu cục bộ. Tạo/sửa nháp trên server và chốt phiếu cần online, phiên/quyền hiện hành và thao tác rõ của người dùng.
- Mạng trở lại không tự đẩy hàng loạt nháp. Session hết hạn không được làm mất nội dung đang nhập.
- Sau restart, dữ liệu nháp giữ đúng owner; mở lại dữ liệu theo đúng actor đã đăng nhập. MVP không bổ sung offline login.
- Không tự thay backend, sản phẩm net48, SQL schema, mô hình nghiệp vụ hoặc các endpoint đang có. Nếu kiểm chứng phát hiện thiếu contract cần thiết, ghi rõ gap và increment backend riêng.

## 3. Backend baseline và nguồn bằng chứng

Repository nguồn: [chung6a8m/MyDmsVn-Vps](https://github.com/chung6a8m/MyDmsVn-Vps).  
SHA đã đối chiếu và kiểm tra lại ngày 01/12/2026: **`489c74df3fdee0cad5b31b74dbf5c527e3b53fe5`**.  
Host: [src/MyDmsVn.Server.AspNetCoreHost](https://github.com/chung6a8m/MyDmsVn-Vps/tree/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/src/MyDmsVn.Server.AspNetCoreHost), target `net10.0`.

Các nguồn bắt buộc đối chiếu ở RD-00B:

| Nguồn tại SHA đã ghim | Mục đích |
| --- | --- |
| [Native host design](https://github.com/chung6a8m/MyDmsVn-Vps/blob/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/docs/architecture/native-aspnetcore10-host.md) | Scalar, error envelope, strict binding và ranh giới native Host |
| [NativeRouteContract](https://github.com/chung6a8m/MyDmsVn-Vps/blob/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/src/MyDmsVn.Server.AspNetCoreHost/Composition/NativeRouteContract.cs) | 57 cặp verb/path theo source; feature gate từng nhóm |
| [NativeApiRegistration](https://github.com/chung6a8m/MyDmsVn-Vps/blob/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/src/MyDmsVn.Server.AspNetCoreHost/Composition/NativeApiRegistration.cs) | OpenAPI, schema transformer và DesktopApiEnabled |
| [WEB2 corpus](https://github.com/chung6a8m/MyDmsVn-Vps/tree/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/docs/contracts/web2-v1) / [WEB3 corpus](https://github.com/chung6a8m/MyDmsVn-Vps/tree/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/docs/contracts/web3-v1) | Auth, Sales, Receipt, Inventory; scalar/negative vectors |
| [WEB4 corpus](https://github.com/chung6a8m/MyDmsVn-Vps/tree/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/docs/contracts/web4-v1) | Canonical intent, fingerprint, operation identity và outcomes |
| [WEB5 contract](https://github.com/chung6a8m/MyDmsVn-Vps/blob/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/docs/contracts/web5-resolution-v1/README.md) | Resolution, terminal certificate và ý nghĩa UNKNOWN |
| [WEB6 corpus](https://github.com/chung6a8m/MyDmsVn-Vps/tree/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/docs/contracts/web6-resend-eligibility-v1) | Tham chiếu mở rộng; không bật resend mặc định |
| [HttpDesktopTransport](https://github.com/chung6a8m/MyDmsVn-Vps/blob/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/src/MyDmsVn.Desktop.Infrastructure.Http/HttpDesktopTransport.cs) / [HttpDesktopOperations](https://github.com/chung6a8m/MyDmsVn-Vps/blob/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/src/MyDmsVn.Desktop.Infrastructure.Http/HttpDesktopOperations.cs) | Hành vi client native đang có: session, pending fence, readback/recovery |
| [Unknown-write recovery runbook](https://github.com/chung6a8m/MyDmsVn-Vps/blob/489c74df3fdee0cad5b31b74dbf5c527e3b53fe5/docs/runbooks/issue-7-unknown-write-recovery.md) | Giới hạn giải phóng UNKNOWN, global fence và readback không journal |

Đây là source/fixture evidence; không phải tuyên bố đã chạy Host, SQL hoặc Rust integration. RD-00B lưu nguồn, SHA, hash manifest/snapshot và coverage tại `contracts/backend-baseline.json` cùng fixture trong repository. Pin không đồng nghĩa máy triển khai phải ở mã nguồn cũ mãi mãi; mọi nâng baseline phải đối chiếu delta và chạy contract tests phù hợp.

## 4. Kiến trúc Rust

### 4.1. Workspace dự kiến

| Crate/vị trí | Trách nhiệm | Giới hạn |
| --- | --- | --- |
| `crates/desktop` | Composition root, eframe app, shell/docking, feature views, shared widgets, platform và local stores | Không chứa nghiệp vụ ghi tồn kho/tài chính |
| `crates/client_core` | Typed IDs, draft, feature state/message/effect, port, operation/session state machine | Không phụ thuộc egui, reqwest hoặc SQLite |
| `crates/api_client` | Wire DTO, mapper, reqwest transport, auth, feature endpoints, canonical protocol | Không chứa UI hoặc truy cập trực tiếp DB nghiệp vụ |
| `contracts` | Baseline metadata và fixture có provenance | Không sao chép trạng thái roadmap/approval của backend |

Dependency đi từ `desktop` đến `client_core` và `api_client`; `api_client` triển khai các port/kiểu ở `client_core`. Composition bằng constructor và dependency rõ ràng. Trait chỉ dùng ở ranh giới cần thay thế/kiểm thử; không xây generic repository, service locator hoặc bản sao MediatR cho client.

Trong mỗi crate tổ chức theo feature (`products`, `warehouses`, `customers`, `goods_receipts`, `sales`). Một mapping có kiểu tại biên wire/UI là chấp nhận được; không dùng chuỗi serialize-deserialize để map object.

### 4.2. State/Message/Effect và bất đồng bộ

- UI thread sở hữu state. Message diễn tả tương tác/kết quả; update chuyển state và phát effect.
- Một Tokio runtime sống cùng ứng dụng; HTTP client dùng chung. Effect runner làm I/O ngoài vòng render và trả message về UI; yêu cầu repaint khi có kết quả.
- Không gọi HTTP, SQLite blocking hoặc `block_on` trong hàm vẽ. Queue có giới hạn; khi đầy, gộp search hoặc báo bận, không block UI và không đánh rơi kết quả ghi.
- Query generation, auth generation và định danh tab/draft/dòng ngăn phản hồi cũ ghi đè state mới. Đổi thứ tự hoặc xóa dòng không dùng index thay cho ID ổn định.
- Session/operation service có lifetime ứng dụng, không theo tab. Đóng tab, đổi layout hoặc restart không giải phóng UNKNOWN.
- Hủy chờ request ở client không chứng minh rollback trên server.

### 4.3. Docking và nháp

RD-01A có docking trong một cửa sổ native: mở/đóng/chuyển tab, split, resize, focus và shortcut theo tab active. Floating `egui::Window` của egui_dock không được mô tả là cửa sổ Windows độc lập.

Layout chỉ lưu cấu trúc và ID ổn định, có schema version và đường khôi phục mặc định. Draft lưu riêng trong SQLite, có revision cục bộ và owner. Reset layout không xóa draft. Thay thế hoặc nâng format layout không được xóa pending operation.

Scope dữ liệu dựa trên server origin, deployment epoch đã xác thực và actor; pending giữ identity/epoch gốc đúng protocol. Đổi epoch giữ draft/layout descriptors cũ cách ly, không tự tái gắn sang dữ liệu mới có thể trùng ID. Không tự thêm tenant header/selector khi API chưa có contract cho nó. Deployment epoch không phải phiên bản binary. Credential không nằm trong layout/draft DB hoặc log.

### 4.4. Grid nhập liệu

Dùng `egui_extras::TableBuilder` với các dòng hiển thị được virtualize. Xây lớp hành vi nhỏ: stable line ID, selected/editing cell, edit buffer, validation, lookup, Tab/Shift+Tab, Enter/Esc và scroll-to-focus. Không xây grid engine tổng quát trước hai màn hình thật.

Decimal editor giữ text đang nhập riêng với giá trị hợp lệ. Không format lại chuỗi sau mỗi phím gây nhảy con trỏ. Phím Enter trong IME composition không được chốt dòng/lưu phiếu sớm. Tách ID dòng UI khỏi ID server: Receipt có thể thay ID dòng khi update; Sales có quy tắc giữ ID dòng hiện hữu và dùng chuỗi `"0"` cho dòng mới.

## 5. Thư viện và chính sách phiên bản

| Nhóm | Lựa chọn |
| --- | --- |
| UI/render | `eframe`, `egui`, wgpu; bộ egui 0.37 là dòng tham chiếu đã khảo sát |
| Docking/table | `egui_dock` 0.22 tương thích dòng tham chiếu; `egui_extras` cùng dòng egui |
| UI tests | `egui_kittest` cùng dòng egui; behavior từ RD-00A, snapshot dùng wgpu |
| Async/HTTP | `tokio`, `reqwest` với cookie jar; TLS cấu hình tập trung, bản Windows ưu tiên native-tls theo đề xuất đã duyệt |
| Dữ liệu | `serde`, `serde_json`, `rust_decimal`, `chrono`, `uuid` cho local/protocol UUID |
| Protocol | `sha2` và `base64`, theo canonical rules của từng contract |
| Cục bộ | `rusqlite` với bundled SQLite, `directories`; connection được sở hữu bởi worker |
| Lỗi/log | `thiserror`, `anyhow` ở ranh giới ứng dụng; `tracing`, `tracing-subscriber`, `tracing-appender` |
| Theo chức năng | `rfd` khi có file dialogs; `wiremock` cho HTTP tests, `proptest` khi giúp kiểm tra parser/state có rủi ro cụ thể |

RD-00A chốt toolchain và `Cargo.lock` sau build tương thích thực tế; không coi version tham chiếu là bằng chứng đã compile. Không bật cả Glow và wgpu trong sản phẩm nếu chưa có nhu cầu. Không bắt buộc `keyring`/persistent sign-in/OIDC ở baseline này. Rust source/Cargo khi được tạo phải có `.editorconfig`/`.gitattributes` rõ ràng; metadata corpus giữ nguyên bytes của nguồn. Tài liệu khởi tạo dùng UTF-8 BOM + CRLF theo quy ước Windows của Owner.

wgpu không đòi một trình duyệt: đây là graphics library native. Windows có D3D12/Vulkan và OpenGL theo cấu hình; OpenGL là đường best-effort, không phải bảo đảm cho mọi máy cũ. Chi phí binary/build/startup phải đo trên bản release; không cam kết số MB/FPS chưa đo.

## 6. Hợp đồng HTTP bắt buộc giữ

### 6.1. Scalar và envelope

| Nhóm field | Representation cần giữ |
| --- | --- |
| Catalog/user/reference IDs | JSON int32; không chuyển tất cả thành UUID/string |
| Document/line int64 IDs | Chuỗi số nguyên canonical; quy tắc zero chỉ ở field cho phép |
| Quantity/price/cost/amount | Invariant decimal string, lexical scale/bounds theo field; không qua f64 |
| Security revision | JSON integer/int64 token; không quoted number và không f64 |
| Calendar date / instant | `yyyy-MM-dd` / UTC `Z` đúng contract và độ chính xác |
| Rowversion / cursor | Opaque token; giữ grammar theo endpoint, không tính toán như số |
| Success / failure | `{data:...}` / `{error:{code,message,details,correlationId?...}}`; HTTP status ở transport |

Sales và Receipt/Inventory có khác biệt về null omission, scale, tên field và kết quả. Request đúng camelCase, allowlist, required/missing/null và duplicate policy. Không đổi envelope sang ProblemDetails. Product save không có expectedVersion; không tự thêm OCC field vào request.

OpenAPI `v1-native` được map trong Development tại `/openapi/v1-native.json`; dùng snapshot có provenance, không tải tài liệu ở runtime Production. Nếu dùng code generation, generated code nằm riêng trong adapter và không sửa tay. DTO wire không trở thành toàn bộ editor state. Corpus độc lập kiểm chứng các semantics OpenAPI không biểu diễn hết.

Catalog/Security/Foundation additive routes phụ thuộc `DesktopApiEnabled`; lookup và các nhóm khác có gate riêng. RD-00B ghi rõ profile có thể dùng. 404 không tự cho phép fallback sang endpoint/protocol khác.

### 6.2. Session và transport

- Theo protocol hiện hữu: login trả access token + user trong data và refresh cookie `__Host-mydmsvn-rt`; refresh xoay cookie; refresh/logout body rỗng.
- Native reqwest dùng cookie jar và bearer trong bộ nhớ; không lưu credential trong SQLite/log hoặc thêm refresh-token header.
- HTTPS, Host và Origin khớp cấu hình public origin; unsafe requests gửi Origin chính xác. Auth POST thêm `X-Requested-With: XMLHttpRequest`; nếu gửi `Sec-Fetch-Site` phải theo rule backend.
- Tắt redirect và retry tự động theo transport policy hiện hữu. Auth operations chạy tuần tự, gắn auth generation. Refresh mơ hồ có thể đã xoay token ở server: giữ draft, kết thúc phiên không chắc chắn và yêu cầu đăng nhập lại; không tự lặp refresh/mutation.
- UI permissions chỉ hướng dẫn tương tác; backend kiểm tra phiên/quyền hiện tại. Sau đăng nhập lại, giữ draft cùng actor và yêu cầu thao tác Save mới; thao tác đã dispatch mơ hồ vẫn UNKNOWN.

### 6.3. Ghi và phục hồi

Phân biệt local draft, server draft và posted document. Trước dispatch ghi, đóng băng intent và lưu record bền vững gồm identity, operation kind, route/target, owner, protocol, epoch/fingerprint khi áp dụng. Recovery dùng digest gốc đã lưu, không tính lại từ draft đang sửa; backend không yêu cầu lưu raw payload chỉ để rehash khi restart. Nội dung nháp được lưu riêng; nếu cần giữ payload cho một flow được duyệt, áp dụng cùng phạm vi owner và chính sách dữ liệu cục bộ. Chỉ gửi khi persistence thành công. Lỗi local storage không được giả thành đã lưu.

**WEB4/WEB5 — Sales và Receipt:**

- WEB4 bao phủ đúng sáu lệnh create/update-draft/post của hai loại chứng từ. UUIDv4 canonical dùng cho operation ID; business mutation gửi `Idempotency-Key` và `X-MyDmsVn-Deployment-Epoch` đúng profile.
- Fingerprint SHA-256 lowercase dựa trên canonical intent `web4-v1`: namespace, kind, method, route scope, target, decimal normalization, note/null và thứ tự lines. Không hash raw JSON hoặc serialize DTO theo mặc định rồi hash.
- Status/resolution GET dùng `X-MyDmsVn-Deployment-Epoch` và `X-MyDmsVn-Operation-Fingerprint` cùng identity đã lưu; fingerprint không phải header bắt buộc của business write. Dùng frozen vectors để so cả canonical bytes lẫn digest.
- `COMMITTED` chỉ giải quyết pending sau khi original outcome/identity khớp. `NOT_EXECUTED` chỉ có ý nghĩa với terminal certificate hợp lệ; cần flow rõ, fresh authorized baseline và explicit new intent.
- `404 Operation.NotObserved`, absent row, expired/unavailable result, cancellation hoặc mất ACK đều không chứng minh không thực hiện. Giữ UNKNOWN qua restart/tab-close.
- WEB6 default-off là extension riêng; eligibility read không thực thi mutation. Không tự bật resend hoặc coi trạng thái ALLOW là một lệnh ghi đã chạy.

**Catalog/Security:**

- Các write này không trở thành journalled WEB4 chỉ vì thêm header. Giữ record/fence trước dispatch và readback theo endpoint được phép.
- Readback quan sát trạng thái hiện tại, không chứng minh request cũ là tác nhân tạo trạng thái đó. Kết quả giống kỳ vọng không đủ để tự clear UNKNOWN hoặc resend.
- Khi chưa có contract giải phóng pending phù hợp, giữ UNKNOWN và mô tả đường đối soát có giới hạn; không phát minh nút local xóa fence rồi tuyên bố an toàn. Backend extension, nếu cần, là công việc riêng có kiểm chứng.

**Khác biệt chứng từ cần có fixture:** cả Sales/Receipt update và post nhận `expectedVersion`; draft save trả version, Sales post trả version nhưng Receipt post không trả. Cả hai có 1–200 dòng có thứ tự. Receipt yêu cầu sản phẩm duy nhất và không gửi line ID khi save; update thay line ID. Sales cho phép dòng trùng/hàng tặng và giữ ID dòng cũ, dùng `"0"` cho dòng mới. Quantity, Sales unitPrice và Receipt input unitCost tối đa 4 chữ số lẻ; Sales postedUnitCost và inventory averageUnitCost tối đa 8, theo lexical rule riêng của contract.

## 7. Tự động hóa và bằng chứng

- Tách update/state thuần khỏi effect runner. Test và production dùng cùng hàm render; test thay API/clock/ID/store bằng dependency xác định được.
- egui_kittest kiểm tra controls qua semantic labels/accessibility, state và thao tác. Docking drag có thể cần pointer test, nhưng assertion phải kiểm tra tab/draft/focus đúng sau hành động.
- Snapshot chọn lọc cho shell/grid/theme/density; cố định font đóng gói, viewport, scale, thời gian và fixture. Runner có adapter phù hợp, ưu tiên môi trường phần mềm xác định được. Không tự regenerate baseline trong CI.
- Golden contract tests Rust chạy trên corpus có pin; mock HTTP không thay thế live Host/SQL integration cho transaction, session/recovery và mất ACK sau COMMIT.
- Bộ gõ Windows thật, chuyển monitor/DPI, RDP và máy in là các kiểm chứng native riêng. Smoke tiếng Việt/IME bắt đầu ở RD-00A/01A để phát hiện sớm lỗi nhập liệu; ma trận native được mở rộng ở RD-07. Chỉ tuyên bố kết quả ở cấu hình/kịch bản đã chạy; kittest không chứng minh mọi hành vi OS.
- A là source/debug/review/test/CI/binary thường xuyên. B là dùng thử laptop theo yêu cầu Owner, không đứng chặn mỗi PR. Không copy trạng thái PASS/lifecycle blocker của repo backend sang repo này.

## 8. Tài liệu kỹ thuật tham chiếu

Các đường dẫn dưới đây là tài liệu thư viện đã dùng để lựa chọn; ghi version thực tế trong lockfile/evidence của RD-00A khi triển khai.

- [eframe 0.37](https://docs.rs/eframe/0.37.0/eframe/) và [renderer](https://docs.rs/eframe/0.37.0/eframe/enum.Renderer.html).
- [egui_dock 0.22](https://docs.rs/egui_dock/0.22.0/egui_dock/) và [egui_kittest 0.37](https://docs.rs/egui_kittest/0.37.0/egui_kittest/).
- [wgpu 30 platform support](https://docs.rs/crate/wgpu/30.0.0/source/README.md) và [kittest renderer implementation](https://docs.rs/egui_kittest/0.37.0/src/egui_kittest/wgpu.rs.html).
- [Tokio GUI/sync integration](https://tokio.rs/tokio/topics/bridging).
- [reqwest cookie jar](https://docs.rs/reqwest/latest/reqwest/cookie/struct.Jar.html), [retry never](https://docs.rs/reqwest/latest/reqwest/retry/fn.never.html) và [TLS](https://docs.rs/reqwest/latest/reqwest/tls/).
- [rust_decimal serde string](https://docs.rs/rust_decimal/latest/rust_decimal/serde/str/index.html), [rusqlite](https://github.com/rusqlite/rusqlite), [OpenAPI Rust generator](https://openapi-generator.tech/docs/generators/rust/).

## 9. Giới hạn của lần chốt thiết kế này

Thiết kế và roadmap được chấp thuận; chưa có ứng dụng Rust, CI runtime hoặc chứng nhận cấu hình Windows. Source backend đã được đọc nhưng chưa chạy trong phiên tạo tài liệu. Phiên bản máy khách được hỗ trợ, số đo hiệu năng, bộ artifact, fixture hash và kết quả integration sẽ được ghi ở increment sở hữu chúng. Đổi renderer, thêm offline posting, đổi auth/contract hoặc thay phạm vi native multi-window cần được thể hiện thành thay đổi thiết kế rõ ràng.
