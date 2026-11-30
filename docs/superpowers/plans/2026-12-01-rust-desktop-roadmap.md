# Kế hoạch triển khai MyDmsVn Rust Desktop

> **Dành cho tác nhân triển khai.** Khi bắt đầu viết mã, dùng `superpowers:subagent-driven-development` hoặc `superpowers:executing-plans` theo phương thức đã chọn. Ô `- [ ]` ghi nhận việc cần làm.

**Mục tiêu.** Xây dựng ứng dụng nghiệp vụ Rust trên Windows để người dùng quản lý danh mục, lập phiếu nhập, lập phiếu bán và in chứng từ qua API MyDmsVn hiện hành.

**Kiến trúc.** UI sở hữu trạng thái và cập nhật theo thông điệp. Bộ xử lý tác vụ chạy trên Tokio ngoài luồng UI. Ba crate tách trạng thái/quy tắc nhập liệu client, adapter HTTP và phần tích hợp desktop. Backend giữ nghiệp vụ, transaction, cấp số, tồn kho và giá vốn.

**Công nghệ.** Rust, egui/eframe với wgpu mặc định, egui_dock, egui_extras TableBuilder, egui_kittest, Tokio, reqwest và rusqlite.

**Thiết kế đã duyệt.** [Thiết kế Rust Desktop](../specs/2026-12-01-rust-desktop-design.md) · [Bảng theo dõi các mốc](../../roadmap/README.md)

**Mốc tài liệu.** Ngày 01-12-2026, múi giờ Asia/Bangkok. Trạng thái `NOT_STARTED` bên dưới là ảnh chụp lúc khởi tạo kế hoạch; trạng thái triển khai hiện hành chỉ cập nhật ở roadmap index. Đường dẫn mã, fixture và workflow là đường dẫn **dự kiến**. Các điều kiện nghiệm thu mô tả kết quả cần đạt trong tương lai.

## Ràng buộc xuyên suốt

- Ưu tiên Windows. Giữ backend, ứng dụng .NET Framework 4.8, mô hình nghiệp vụ và cơ sở dữ liệu hiện hữu. Tái sử dụng ngữ nghĩa HTTP mà client .NET Framework 4.8 đang dùng.
- Đối chiếu nguồn từ `chung6a8m/MyDmsVn-Vps` tại commit `489c74df3fdee0cad5b31b74dbf5c527e3b53fe5`. Host chuẩn nằm ở `src/MyDmsVn.Server.AspNetCoreHost`, target .NET 10.
- `client_core` chứa kiểu miền, trạng thái tính năng, thông điệp, tác vụ và giao diện cổng. Giữ egui, HTTP và SQL ở ngoài crate này. `api_client` ánh xạ DTO và thực thi giao tiếp HTTP. `desktop` ghép ứng dụng, hiển thị, lưu cục bộ và tích hợp Windows.
- Dùng egui_kittest ngay từ chương trình chạy được đầu tiên. Dùng egui_dock cho shell RD-01A. Kiểm tra họ phiên bản ứng viên egui 0.37 và egui_dock 0.22 trong RD-00A trước khi chốt bộ phiên bản tương thích.
- Worker dùng runtime Tokio sống cùng ứng dụng. UI gửi yêu cầu qua hàng đợi giới hạn bằng thao tác không chặn, nhận kết quả qua thông điệp. Mỗi kết quả mang định danh và thế hệ phù hợp để UI loại bỏ phản hồi đã cũ.
- Ngoại tuyến chỉ lưu nháp cục bộ. Tạo nháp máy chủ, cập nhật nháp máy chủ và ghi sổ đều cần kết nối, phiên đang hợp lệ và thao tác rõ ràng của người dùng. Mở lại ứng dụng, đăng nhập lại hoặc có mạng trở lại không tự gửi thay đổi.
- SQLite cục bộ giữ nháp và bản ghi theo dõi thao tác đang chờ xác minh, độc lập với nơi lưu bố cục. Cookie và token chỉ tồn tại trong bộ nhớ. Partition theo server origin, deployment epoch đã xác thực và actor; sau restart chỉ mở nháp đúng phạm vi. Đổi epoch giữ dữ liệu cũ cách ly, không tự gán sang DB mới. MVP không bổ sung offline login.
- Trên dây, số thập phân, ID chứng từ và ID dòng 64 bit là chuỗi JSON. ID danh mục và người dùng là số JSON `i32`. Revision bảo mật là số JSON `i64`. Ngày dùng `yyyy-MM-dd`, thời điểm UTC kết thúc bằng `Z`. Giữ nguyên nội dung version và cursor.
- Dùng envelope thành công có `data` và envelope lỗi của host. Đối chiếu allowlist trường theo từng request/response và quy tắc nghiêm ngặt của host. Bảo toàn độ chính xác số qua phép đổi kiểu và ghi đĩa.
- HTTPS, Origin khớp chính xác, auth POST mang `X-Requested-With: XMLHttpRequest`, cookie refresh `__Host-mydmsvn-rt` và access token bearer. Tuần tự hóa tác vụ auth, chặn kết quả phiên cũ, tắt tự chuyển hướng và tự thử lại. Giai đoạn này không yêu cầu OIDC hoặc keyring.
- Phân biệt nháp cục bộ, nháp trên máy chủ và chứng từ đã ghi sổ cả ở UI lẫn cơ chế lưu. Một lần bấm ghi sổ không được sinh hai ý định thực hiện.
- Môi trường A dành cho phát triển, CI và tạo artifact. Chỉ sử dụng laptop B khi có yêu cầu cụ thể. Bằng chứng thử trên Windows, IME, RDP, DPI và máy in phải ghi rõ điều kiện thực tế đã thử.

## Năm tình huống cần tập trung khi duyệt

| Điều kiện | Hành vi cần quan sát | Mốc sở hữu ca kiểm thử |
| --- | --- | --- |
| Phản hồi về sau khi đăng xuất, đổi phiên, đóng tab hoặc sắp lại dòng | Loại phản hồi sai thế hệ hoặc sai đối tượng, giữ đúng dữ liệu dòng còn hiệu lực | RD-01B, RD-02A, RD-05 |
| Mất phản hồi sau khi server có thể đã nhận lệnh | Giữ bản ghi bền vững, tra trạng thái hoặc đọc lại theo đúng họ endpoint, ngăn gửi trùng | RD-02B, RD-03, RD-05, RD-06 |
| ID vượt giới hạn chính xác của JavaScript, số lẻ nhiều chữ số hoặc cursor lạ | Không làm tròn, ép kiểu hoặc tái tạo giá trị opaque | RD-00B, RD-03 |
| Bố cục hỏng hoặc ứng dụng bị đóng giữa hai lần lưu | Phục hồi độc lập bản nháp và bản ghi chờ xác minh, hiển thị được khi bố cục phải tạo lại | RD-01B, RD-02B |
| Đang gõ tiếng Việt hoặc chỉ dùng bàn phím khi lưới đổi dòng | Focus và ô đang sửa đúng đối tượng, phím xác nhận không gây ghi sổ ngoài ý muốn | RD-01A, RD-05, RD-07 |

## Bản đồ phần việc

| Thành phần dự kiến | Trách nhiệm |
| --- | --- |
| `Cargo.toml`, `Cargo.lock`, `.github/workflows/desktop-ci.yml` | Workspace, phiên bản đã xác minh, quy trình kiểm tra ở A |
| `crates/client_core/src/` | Mô hình thuần Rust, reducer, thông điệp, effect, cổng lưu trữ và API |
| `crates/api_client/src/`, `crates/api_client/tests/` | Transport, DTO và kiểm thử hợp đồng |
| `contracts/backend-baseline.json`, `contracts/openapi/`, `contracts/fixtures/` | SHA nguồn, manifest hash, snapshot và mẫu dữ liệu có provenance |
| `crates/desktop/src/`, `crates/desktop/tests/` | Shell, workspace, grid nghiệp vụ, adapter cục bộ và kiểm thử UI |
| `docs/roadmap/README.md` | Trạng thái mốc, phụ thuộc và bằng chứng sau khi thực hiện |

RD-00A và RD-00B có thể bắt đầu song song. Mỗi mốc kết thúc bằng bản thay đổi có thể duyệt cùng bằng chứng tương ứng. Một mốc lớn có thể có nhiều PR. Ví dụ RD-07 gồm phần in và phần phát hành, cùng dùng trạng thái RD-07.

### Bằng chứng để duyệt mỗi mốc

Các lệnh dưới đây dự kiến dùng sau khi workspace Rust được tạo. Mỗi PR ghi lại môi trường, lệnh và kết quả thực tế. Với lỗi hồi quy, người triển khai thêm ca tái hiện, xác nhận ca đó thất bại trước khi sửa rồi chạy lại sau khi sửa.

| Lớp kiểm tra | Bằng chứng trong PR | Mốc bắt đầu |
| --- | --- | --- |
| Workspace | `cargo fmt --all -- --check`, chạy Clippy cho các target của workspace, `cargo test --workspace --locked` và build Windows với lockfile | RD-00A |
| Hợp đồng | Fixture có nguồn, đối chiếu DTO đầu ra và đầu vào, vector chuẩn, transcript HTTP đã lọc bí mật | RD-00B |
| Trạng thái | Chuỗi thông điệp đầu vào, trạng thái và danh sách effect đầu ra, bao gồm số lần gửi mutation | RD-01B |
| Luồng UI | egui_kittest thao tác qua hàm render thực với đồng hồ và effect giả, kiểm tra trạng thái người dùng nhìn thấy | RD-00A, mở rộng ở mỗi tính năng |
| Adapter lưu trữ | SQLite tạm trên đĩa, đóng/mở lại, tiêm lỗi ở ranh giới giao dịch và xác minh dữ liệu còn đọc được | RD-01B |
| Host/SQL integration | Backend SHA/profile/schema đã ghi nhận, dữ liệu kiểm thử riêng và transcript đã lọc bí mật; auth/session, ghi thực, mất ACK và recovery | RD-02A/B; vòng đời Receipt/Sales tại RD-05/06 |
| Hệ điều hành | Artifact đã xác định, môi trường Windows cụ thể, bước smoke và kết quả quan sát được | RD-00A/01A; mở rộng RD-07 |

Khi đổi font, viewport hoặc adapter của bộ snapshot, lưu nguyên nhân và duyệt chênh lệch ảnh. Các kiểm tra nghiệp vụ vẫn cần khẳng định kết quả bằng dữ liệu, chẳng hạn số request post và ID chứng từ cuối cùng, dù ảnh giao diện có khớp.

Live integration chạy trên Host/SQL dành cho kiểm thử ở A, không đòi dùng laptop B. Khi môi trường chưa sẵn sàng, ghi `NOT_RUN` cho ca chưa chạy và `BLOCKED` cho phần nghiệm thu liên quan; mock/fixture PASS không được thay bằng chứng này.

## RD-00A · Chạy thử renderer và kiểm thử UI đầu tiên

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** thiết kế đã duyệt.

**Bàn giao.** Một chương trình Windows tối thiểu dùng eframe/wgpu và một harness egui_kittest gọi cùng hàm vẽ với chương trình. Chốt bộ phiên bản Rust/crate sau khi kiểm tra, ghi rõ adapter đồ họa và giới hạn quan sát được.

**Đường dẫn dự kiến.** `Cargo.toml`, `Cargo.lock`, `crates/desktop/src/main.rs`, `crates/desktop/src/app.rs`, `crates/desktop/tests/renderer_spike.rs`, `.github/workflows/desktop-ci.yml`.

- [ ] Tạo cửa sổ có tiếng Việt và grid nhập mẫu nhỏ: text, decimal edit buffer, Tab/Enter/Esc và thay đổi state quan sát được. Dùng cùng hàm render trong app và harness; smoke bộ gõ Windows sớm để kiểm tra Enter khi đang IME composition.
- [ ] Kiểm tra tính tương thích của eframe, egui, egui_dock, egui_extras và egui_kittest khi dùng wgpu. Kiểm tra cây phụ thuộc để tránh nhiều bản egui không tương thích.
- [ ] Tách đồng hồ và nơi thực thi effect khỏi UI. Cố định kích thước viewport, font nhúng và cấu hình adapter phần mềm cho snapshot tham chiếu.
- [ ] Trên A, dựng pipeline format, lint, test và build Windows. Cho xem chênh lệch ảnh khi thử đổi nội dung, duyệt baseline trước khi nhận ảnh mới.

**Điều kiện nghiệm thu.** Thao tác bàn phím đổi trạng thái trong harness. Ảnh dựng lặp lại có thể so sánh trong cùng môi trường. Bằng chứng khởi động cửa sổ Windows được ghi riêng với log headless. Nếu thiếu điều kiện chạy, ghi rõ phần kiểm thử còn chờ.

## RD-00B · Cố định hợp đồng backend và bộ mẫu

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** commit backend đã chỉ định. Có thể thực hiện đồng thời với RD-00A.

**Bàn giao.** Bản đồ endpoint và fixture có nguồn cho auth, catalog/security, phiếu nhập, phiếu bán và các nhánh WEB4/WEB5/WEB6. Mỗi dòng ghi method, đường dẫn, quyền, header, hình dạng body, envelope và nguồn tại commit chuẩn.

**Đường dẫn dự kiến.** `contracts/backend-baseline.json`, `contracts/openapi/v1-native.json`, `contracts/fixtures/`, `crates/api_client/tests/contract_fixtures.rs`, `crates/api_client/src/dto.rs`.

- [ ] Đọc route, DTO, handler và test/vector tại host .NET 10. Đối chiếu cách client .NET Framework 4.8 gọi khi cần giải thích hành vi hiện hữu. Ghi URL, SHA, hash file và coverage cho fixture; giữ corpus trong repo để kiểm thử không cần sibling checkout.
- [ ] Ghi snapshot OpenAPI `v1-native` từ Development; không phụ thuộc việc truy cập nó ở Production. Lập ma trận feature gate/profile, gồm `DesktopApiEnabled`, và xác nhận 404 không kích hoạt fallback tự động.
- [ ] Ghi fixture thành công, validation, auth và conflict lấy từ hợp đồng. Thử sai kiểu ID, ngày, thời điểm, version/cursor và trường ngoài allowlist ở đúng chiều truyền.
- [ ] Kiểm tra ID chuỗi vượt `2^53`, số thập phân giữ nguyên độ chính xác, ID danh mục/người dùng dạng số và revision bảo mật ngoài miền `i32`. Phân biệt quantity/unitPrice/Receipt input unitCost tối đa 4 chữ số lẻ với posted/average unitCost 8 chữ số; giữ lexical rule theo field. Giải mã lỗi theo envelope riêng của host.
- [ ] Mang vector fingerprint `web4-v1` sang bộ kiểm thử, ghi rõ quy tắc chuẩn hóa và deployment epoch. Ghi bảng phạm vi journal từng endpoint, kể cả nhóm catalog/security.

**Điều kiện nghiệm thu.** Fixture và vector chạy được ở A, truy ngược được về đúng commit và bao gồm trường hợp parser phải từ chối. Có đủ dữ liệu để viết adapter mà không phải suy đoán ngữ nghĩa ghi hoặc tạo endpoint phía server.

## RD-01A · Shell có docking, menu và bàn phím

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-00A.

**Bàn giao.** Cửa sổ chính, điều hướng, vùng tài liệu dùng egui_dock, danh tính tab ổn định và khung lưới nghiệp vụ nhỏ xây bằng egui_extras TableBuilder.

**Đường dẫn dự kiến.** `crates/desktop/src/shell.rs`, `crates/desktop/src/dock.rs`, `crates/desktop/src/business_grid.rs`, `crates/desktop/tests/shell.rs`.

- [ ] Cho phép mở tính năng từ menu, chọn, di chuyển, đóng tab, split/resize và chuyển focus bằng bàn phím. Đặt tên truy cập cho điều khiển được tự động hóa.
- [ ] Xây phần dùng chung tối thiểu của lưới cho lựa chọn, sửa ô và điều hướng. Dữ liệu và logic xác nhận thuộc tính năng gọi lưới.
- [ ] Viết ca harness cho menu → mở tab → sửa ô → chuyển focus → quay lại tab. Thử tab trùng tên nhưng khác ID, di chuyển tab, split và resize; kiểm tra state/focus sau từng thao tác.
- [ ] Kiểm tra khi ô còn đang nhập, phím Enter không kích hoạt hành động nghiệp vụ ở cấp cửa sổ. Duyệt snapshot với font và viewport đã chốt; chạy smoke tiếng Việt/IME trên Windows từ mốc này để kiểm tra Enter khi đang composition.
- [ ] Xuất artifact Windows release tải/chạy được từ CI, kèm commit và checksum. Duy trì artifact qua các mốc sau; RD-07 bổ sung quy trình cài đặt, nâng cấp và vận hành.

**Điều kiện nghiệm thu.** Luồng thao tác chính đi được bằng bàn phím trên cùng hàm render với app. Di chuyển tab, split/resize giữ đúng trạng thái và focus. Có artifact Windows và bằng chứng smoke bàn phím/IME ở cấu hình đã chạy; ghi rõ phần native chưa thử, không suy ra từ ảnh headless.

## RD-01B · Vòng đời workspace và lưu nháp cục bộ

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-01A và quy tắc owner/ID đã đối chiếu ở RD-00B.

**Bàn giao.** Mô hình workspace sở hữu tab, nháp và dòng có ID ổn định. Adapter SQLite dùng rusqlite lưu nháp cục bộ, có giao dịch, phiên bản schema và khôi phục sau khởi động. Tệp bố cục được xử lý độc lập.

**Đường dẫn dự kiến.** `crates/client_core/src/workspace.rs`, `crates/client_core/src/drafts.rs`, `crates/desktop/src/storage/drafts.rs`, `crates/desktop/src/storage/layout.rs`, `crates/desktop/tests/workspace_restore.rs`.

- [ ] Tách thao tác đóng tab khỏi xóa nháp. Cho người dùng thấy lỗi lưu và giữ nội dung đang sửa khi lưu thất bại.
- [ ] Gắn thông điệp với workspace/tab/nháp/dòng và thế hệ phù hợp. Dùng Tokio lâu dài và hàng đợi có giới hạn, hiển thị trạng thái bận khi không thể tiếp nhận thêm tác vụ.
- [ ] Lưu nháp theo giao dịch, có revision cục bộ và schema version. Khi khởi động, phục hồi nháp thuộc đúng owner và lùi về bố cục mặc định nếu layout hỏng/không tương thích. Reset layout không xóa nháp hoặc pending store sẽ tích hợp ở RD-02B.
- [ ] Kiểm tra đóng rồi mở tab cùng tên, đổi vị trí dòng khi có phản hồi muộn, ghi SQLite thất bại và khởi động lại sau khi phá tệp bố cục.
- [ ] Kiểm tra chuyển từ mất mạng sang có mạng khi có nháp cục bộ. Số request thay đổi dữ liệu phải giữ ở 0 cho đến khi người dùng chọn thao tác gửi.

**Điều kiện nghiệm thu.** Khôi phục đủ nháp đã lưu sau khi đóng ứng dụng, phản hồi cũ không sửa nhầm nháp và queue đầy không làm treo UI. Có thể chia PR theo mô hình vòng đời, sau đó adapter lưu và khôi phục.

## RD-02A · Phiên đăng nhập và API client

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-00B và RD-01A.

**Bàn giao.** Client HTTPS gọi auth và endpoint cần bearer, bộ điều phối tuần tự các thao tác auth, trạng thái phiên thống nhất để UI quyết định lúc nào có thể gửi.

**Đường dẫn dự kiến.** `crates/api_client/src/transport.rs`, `crates/api_client/src/auth.rs`, `crates/client_core/src/session.rs`, `crates/desktop/src/session_ui.rs`, `crates/api_client/tests/session_contract.rs`.

- [ ] Kiểm thử login/refresh/logout theo fixture. Kiểm tra exact Origin, header auth POST, phạm vi cookie và header bearer của request đến đúng đích.
- [ ] Tắt theo redirect và tự retry trong transport. Đối chiếu mã lỗi và envelope để UI phân biệt hết phiên, thiếu quyền, validation, lỗi mạng.
- [ ] Tuần tự hóa auth, gắn thế hệ với request và response. Đăng xuất hoặc đổi tài khoản phải vô hiệu hóa kết quả auth lẫn kết quả nghiệp vụ thuộc phiên trước. Nếu refresh mất phản hồi và có thể đã xoay cookie, kết thúc phiên không chắc chắn, giữ nháp và yêu cầu đăng nhập lại.
- [ ] Đặt bí mật trong bộ nhớ. Kiểm tra log, dữ liệu SQLite, snapshot và thông báo lỗi bằng credential giả có thể nhận diện.
- [ ] Trong harness, mô phỏng mất mạng, hết hạn và đăng nhập lại. Giữ nháp cục bộ, yêu cầu người dùng bấm gửi lại theo quy tắc thao tác và phục hồi tương ứng.
- [ ] Đối chiếu trên Host/SQL kiểm thử: login, refresh rotation, logout và session/quyền hiện hành. Ghi SHA/profile backend, không dùng kết quả mock làm bằng chứng session SQL.

**Điều kiện nghiệm thu.** Yêu cầu đồng thời không tạo nhiều lần refresh cạnh tranh. Refresh trả về sau logout không khôi phục phiên. Redirect không đưa token sang đích khác. Lỗi auth không tự phát lại mutation.

## RD-02B · Theo dõi ghi và phục hồi kết quả chưa rõ

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-00B, RD-01B và RD-02A.

**Bàn giao.** Bản ghi bền vững cho từng ý định thay đổi, trạng thái chưa rõ và màn hình đối soát. Quy tắc phục hồi tách theo hai họ API, được dùng lại ở các mốc nghiệp vụ.

**Đường dẫn dự kiến.** `crates/client_core/src/recovery.rs`, `crates/api_client/src/web4.rs`, `crates/api_client/src/web5.rs`, `crates/desktop/src/storage/pending.rs`, `crates/desktop/src/recovery_ui.rs`, `crates/api_client/tests/recovery_contract.rs`.

- [ ] Với create/update/post của Sales và Receipt, đóng băng ý định, tạo operation ID UUIDv4 và lưu identity/owner/route/target/epoch/fingerprint trước dispatch. Business write chỉ dùng hai header protocol `Idempotency-Key` và `X-MyDmsVn-Deployment-Epoch`. Nếu không ghi được record cục bộ, dừng trước khi gửi.
- [ ] So kết quả với vector của host, kể cả các trường hợp khác biểu diễn nhưng quy tắc chuẩn hóa cho cùng fingerprint. Hash trực tiếp byte JSON không đáp ứng hợp đồng này.
- [ ] Khi chưa rõ kết quả, giữ global write fence qua đóng tab/restart. Status/resolution GET gửi `X-MyDmsVn-Deployment-Epoch` và `X-MyDmsVn-Operation-Fingerprint` từ record gốc; không tính lại digest từ draft đang sửa. Gắn phản hồi với đúng operation và phạm vi máy chủ.
- [ ] `COMMITTED` chỉ kết thúc pending khi original outcome/identity khớp. `NOT_EXECUTED` cần terminal certificate hợp lệ, bảo toàn nháp, tải baseline được cấp quyền hiện hành rồi mới cho người dùng xác nhận **ý định mới**. `404 Operation.NotObserved`, kết quả hết hạn/không sẵn có, mất kết nối hoặc đổi epoch giữ nguyên `UNKNOWN`.
- [ ] Với Catalog/Security, lưu pending cho write không journal và đọc lại qua endpoint được phép. Ngay cả `READBACK_OBSERVED` khớp dữ liệu mong đợi vẫn giữ `UNKNOWN` cùng global fence: baseline backend chưa có contract giải phóng các pending này. Không tạo nút xóa fence hoặc tự gửi lại; nêu rõ giới hạn và tách công việc backend nếu cần thay đổi.
- [ ] Giữ WEB6 tắt mặc định. Nếu triển khai luồng tùy chọn, tách PR, đối chiếu riêng hợp đồng và yêu cầu hành động chủ động. Không có đường tự gửi lại từ worker, timer hoặc khi khởi động.
- [ ] Chạy live Host/SQL với một mutation thật: server COMMIT nhưng transport làm mất ACK, khởi động lại client và đối soát operation gốc. Chứng minh kết quả gốc khớp, pending bền vững và không có mutation tự gửi thêm. Ghi rõ nhánh terminal/operator chưa chạy nếu thiếu môi trường hoặc dữ liệu kiểm thử.

**Điều kiện nghiệm thu.** Tiêm lỗi sau khi lưu ý định, sau khi gửi nhưng trước phản hồi, rồi khởi động lại. Bản ghi vẫn còn khi bố cục hỏng. Với mỗi nhánh WEB5 và readback, kiểm số mutation gửi đi và kiểm thao tác bị khóa/mở đúng lúc. Có bằng chứng live COMMIT/mất ACK/restart/status; phần integration bắt buộc chưa chạy không được đánh dấu VERIFIED/COMPLETE.

**Ma trận đối soát cần chứng minh ở RD-02B**

| Khi mở lại operation | Kết quả người dùng nhìn thấy | Hành động được phép |
| --- | --- | --- |
| WEB5 xác minh `COMMITTED`, identity/outcome khớp | Đã thực hiện, liên hệ được chứng từ gốc | Mở kết quả, kết thúc theo dõi ý định cũ |
| WEB5 trả chứng nhận `NOT_EXECUTED` hợp lệ | Ý định cũ chưa thực hiện | Giữ nháp, lấy baseline được cấp quyền rồi người dùng xem lại và xác nhận ý định mới |
| WEB5 trả `404 NotObserved` hoặc tra cứu thất bại | Chưa xác định | Tiếp tục đối soát trong phạm vi operation gốc |
| Catalog/Security có mutation chưa rõ, kể cả readback khớp | Hiện dữ liệu quan sát được và trạng thái `UNKNOWN` | Giữ global fence; baseline chưa có contract để giải phóng pending này |

## RD-03 · Danh mục sản phẩm

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-01A, RD-02A và RD-02B.

**Bàn giao.** Danh sách, tìm kiếm/phân trang, form và các thao tác sản phẩm mà endpoint chuẩn hỗ trợ. Màn hình dùng lưới chung, hợp đồng DTO và readback không journal.

**Đường dẫn dự kiến.** `crates/client_core/src/products.rs`, `crates/api_client/src/products.rs`, `crates/desktop/src/products_ui.rs`, `crates/desktop/tests/products.rs`.

- [ ] Duyệt phần tra cứu trước. Giữ cursor opaque và bỏ phản hồi tra cứu phiên bản cũ sau khi đổi bộ lọc, tab hoặc phiên.
- [ ] Duyệt phần chỉnh sửa sau. Product save chỉ gửi `code`, `name`, `unit`; thao tác active chỉ gửi `isActive`. Product không có trường OCC do client tự thêm. Hiển thị lỗi theo trường khi host cung cấp thông tin tương ứng.
- [ ] Cho người dùng chủ động lưu khi online và có quyền. Lưu pending trước dispatch; khi mất phản hồi, hiển thị dữ liệu đọc lại cùng `UNKNOWN` và giữ global fence theo RD-02B, kể cả dữ liệu khớp kỳ vọng.

**Điều kiện nghiệm thu.** Hai truy vấn trả về ngược thứ tự vẫn hiện đúng kết quả. Gửi một lần khi bấm lưu, không gửi lúc offline. Sau restart, thay đổi Product còn nghi vấn không bị biến thành một create mới hoặc gán kết quả WEB5.

## RD-04 · Kho và khách hàng

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-02B và RD-03.

**Bàn giao.** Tra cứu và chỉnh sửa kho, khách hàng trong giới hạn từng endpoint. Cung cấp bộ chọn kho/khách dùng cho chứng từ. Tách PR kho và khách nếu quy tắc xác thực hoặc DTO của hai danh mục khác nhau.

**Đường dẫn dự kiến.** `crates/client_core/src/warehouses.rs`, `crates/client_core/src/customers.rs`, `crates/api_client/src/catalog.rs`, `crates/desktop/src/catalog_ui.rs`, `crates/desktop/tests/catalog.rs`.

- [ ] Chốt trường, ID `i32`, quyền đọc/ghi, phân trang và validation của từng endpoint bằng fixture RD-00B. Mỗi form có DTO riêng theo hợp đồng.
- [ ] Giữ lựa chọn theo ID khi nhiều kết quả trùng tên, đổi trang hoặc tải lại. Phản hồi tìm kiếm cũ không thay đổi lựa chọn người dùng đã xác nhận.
- [ ] Dùng readback và hàng rào bền vững của Catalog cho ghi chưa rõ. Trong kiểm thử, thử hai danh mục có ID số bằng nhau để xác nhận đối soát nhắm đúng thực thể.
- [ ] Kiểm tra người dùng chỉ đọc, từ chối quyền từ host và phiên hết hạn giữa lúc sửa. UI cần bảo toàn nội dung đang nhập và phản ánh kết quả thực tế của server.

**Điều kiện nghiệm thu.** Bộ chọn trả đúng ID cho tính năng gọi và xử lý được tập kết quả rỗng. Với ghi mơ hồ, kể cả readback khớp, màn hình vẫn thể hiện `UNKNOWN` và giữ global fence sau khi mở lại.

## RD-05 · Phiếu nhập hàng

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-01B, RD-02B, RD-03 và RD-04.

**Bàn giao.** Soạn nhiều dòng, chọn kho/sản phẩm, lưu nháp cục bộ, tạo/cập nhật nháp server và ghi sổ có xác nhận theo hợp đồng Receipt. Chia thành hai phần có thể duyệt độc lập.

**Đường dẫn dự kiến.** `crates/client_core/src/receipt.rs`, `crates/api_client/src/receipt.rs`, `crates/desktop/src/receipt_ui.rs`, `crates/desktop/tests/receipt_flow.rs`.

- [ ] **Phần soạn thảo.** Giữ ID dòng nháp ổn định trong khi thêm/xóa/sắp xếp. Receipt có 1–200 dòng, sản phẩm duy nhất; save không gửi server line ID và update có thể cấp lại chúng. Quantity/input unitCost giữ scale tối đa 4, hiển thị tổng và lỗi theo dòng.
- [ ] **Phần gửi và ghi sổ.** Tách lưu cục bộ, tạo/cập nhật nháp server và post. Update/post gửi `expectedVersion` opaque; save trả version, Receipt post không trả version. Không giả định mọi ACK có cùng DTO. Mỗi lần gửi cần phiên hiện tại, mạng và thao tác rõ ràng.
- [ ] Áp dụng WEB4/WEB5 cho create, update và post. Xử lý version conflict mà vẫn giữ nội dung đang sửa, cho đối chiếu dữ liệu server trước quyết định tiếp theo.
- [ ] Trong harness, sửa ô rồi di chuyển dòng khi đang chờ tra sản phẩm, đổi focus bằng bàn phím và bấm post liên tiếp. Kiểm tra giá trị về đúng dòng và chỉ có một yêu cầu cho ý định đó.
- [ ] Mô phỏng post đã commit nhưng mất phản hồi. Khởi động lại, tra cứu theo operation gốc và khôi phục đúng trạng thái phiếu với số request post bổ sung bằng 0.
- [ ] Chạy vòng đời Receipt thật trên Host/SQL kiểm thử: create, update, conflict, post và đọc kết quả. Đối chiếu server line IDs, version/ACK và tồn kho từ server theo fixture; ghi bằng chứng riêng với kết quả harness.

**Điều kiện nghiệm thu.** Có thể soạn/lưu/mở lại nháp khi offline. Khi online, hoàn tất vòng đời qua các hành động tường minh và xem kết quả ghi sổ từ server. Mất quyền hoặc response cũ không thể đưa phiếu về trạng thái thành công giả.

## RD-06 · Phiếu bán hàng

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-04 và RD-05.

**Bàn giao.** Luồng Sales từ chọn khách, kho và sản phẩm đến nháp server và ghi sổ. Dùng lại cơ chế nháp, lưới và phục hồi đã được kiểm chứng ở Receipt, giữ riêng DTO và quy tắc nghiệp vụ Sales.

**Đường dẫn dự kiến.** `crates/client_core/src/sales.rs`, `crates/api_client/src/sales.rs`, `crates/desktop/src/sales_ui.rs`, `crates/desktop/tests/sales_flow.rs`.

- [ ] Duyệt luồng nhập liệu với 1–200 dòng, cho phép trùng sản phẩm và hàng tặng theo fixture Sales. Quantity/unitPrice tối đa 4 chữ số lẻ; postedUnitCost 8. Giữ server line ID hiện hữu và gửi chuỗi `"0"` cho dòng mới; ID UI vẫn ổn định độc lập.
- [ ] Duyệt thao tác online riêng cho tạo, cập nhật và ghi sổ. Update/post gửi `expectedVersion`; Sales post có version trong kết quả. Khi conflict, giữ bản người dùng đang sửa để đối chiếu và quyết định bước tiếp theo.
- [ ] Phân biệt ý định Sales với Receipt kể cả khi ID chứng từ trùng giá trị. Thử `COMMITTED`, `NOT_EXECUTED` và `404 NotObserved` khi mất phản hồi cho một mutation Sales.
- [ ] Thử luồng đăng xuất rồi đăng nhập tài khoản khác khi đang có nháp và operation chưa rõ. Tài khoản mới không được nhận phản hồi cũ hoặc tự xử lý nháp của tài khoản trước.
- [ ] Chạy vòng đời Sales thật trên Host/SQL kiểm thử, gồm dòng trùng, hàng tặng, update/post và recovery mất ACK. Đối chiếu tổng/giá vốn và trạng thái do server trả về; không dùng tính toán client để chứng nhận nghiệp vụ.

**Điều kiện nghiệm thu.** Người dùng phân biệt được các trạng thái nháp/đã ghi sổ/đang đối soát. Với chứng nhận chưa thực hiện, chỉ thao tác mới được người dùng xác nhận mới tạo operation mới. Bản ghi chưa rõ không tạo request bán hàng thứ hai khi có mạng lại.

## RD-07 · In và bàn giao bản Windows

**Trạng thái khi khởi tạo** `NOT_STARTED`. **Phụ thuộc** RD-05; RD-06 cho phạm vi Sales. Có thể bắt đầu phần in Receipt trước, hoàn tất toàn mốc sau khi đủ cả hai loại chứng từ.

**Bàn giao.** Quy trình in chứng từ theo ngữ nghĩa backend/net48 đã đối chiếu, hoàn thiện đóng gói/nâng cấp và hướng dẫn vận hành trên nền artifact Windows đã có từ RD-01A.

**Đường dẫn dự kiến.** `crates/desktop/src/printing.rs`, `crates/desktop/tests/print_flow.rs`, `.github/workflows/desktop-release.yml`, `docs/operations/windows-release.md`.

- [ ] **Phần in.** Đối chiếu nguồn và mẫu từ backend/net48 cho chứng từ được hỗ trợ. Chỉ in đúng bản/đúng chứng từ người dùng chọn, phân biệt nguồn dữ liệu khi hiển thị bản in.
- [ ] Kiểm tra tiếng Việt, số, ngày, dấu trang và phiếu nhiều dòng trên đầu ra mẫu. Kiểm tra hủy hộp thoại, máy in không khả dụng và quyền truy cập chứng từ. In lại không phát sinh mutation nghiệp vụ.
- [ ] **Phần phát hành.** Ở A, tạo artifact Windows có version, checksum và liên hệ tới commit, lưu kết quả kiểm thử cùng bản build. Ghi cách cài/chạy, tìm log đã lọc bí mật và bảo toàn nháp khi cập nhật.
- [ ] Chạy smoke trên Windows trong điều kiện thực có, ghi phiên bản Windows, adapter, font, DPI và kết quả. Thử nhập tiếng Việt bằng IME, chuyển màn hình/DPI, phiên RDP và in vật lý khi có môi trường tương ứng.
- [ ] Chỉ đưa bản build sang laptop B theo yêu cầu. Ghi phần đã thử, phần chưa thử, artifact cụ thể và lỗi còn mở. Ảnh headless không thay cho bằng chứng thiết bị thật.

**Điều kiện nghiệm thu.** Duyệt đầu ra in của phiếu nhập và phiếu bán. Artifact tải về có checksum khớp, chạy được theo hướng dẫn trên Windows đã ghi nhận. Trạng thái bàn giao thể hiện chính xác phạm vi thử nghiệm thực tế.

## Trình tự bắt đầu

1. Đọc thiết kế và cố định nguồn fixture theo commit backend đã ghi.
2. Mở RD-00A để kiểm tra công cụ dựng và renderer. Có thể mở RD-00B đồng thời để thu fixture và vector từ host.
3. Gắn bằng chứng kiểm tra và PR vào bảng theo dõi ở mỗi mốc. Chỉ cập nhật trạng thái triển khai khi công việc tương ứng thực sự bắt đầu hoặc đã đáp ứng điều kiện nghiệm thu.
