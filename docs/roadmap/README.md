# Roadmap và trạng thái MyDmsVn.RustDesktop

**Ngày ghi nhận:** 01/12/2026 (Asia/Bangkok).  
**Thiết kế:** [baseline đã duyệt](../superpowers/specs/2026-12-01-rust-desktop-design.md).  
**Chi tiết thực hiện:** [kế hoạch theo increment](../superpowers/plans/2026-12-01-rust-desktop-roadmap.md).

Đây là **nguồn duy nhất về trạng thái triển khai hiện hành** của repository. Thiết kế, checklist kế hoạch và tài liệu backend mô tả phạm vi hoặc bằng chứng theo mốc; không tự cập nhật trạng thái ở bảng này.

## Phạm vi đã được Owner duyệt

- RustDesktop là client Windows trước, dùng egui/eframe + **wgpu**.
- **Docking ngay từ RD-01A**; khôi phục workspace và nháp ở RD-01B.
- **egui_kittest ngay từ RD-00A**, không chờ tới khi màn hình nghiệp vụ hoàn thành.
- Offline chỉ tiếp tục nhập và lưu nháp cục bộ; không xác nhận chứng từ, cấp số hoặc ghi tồn kho offline.
- Dùng backend MyDmsVn-Vps tại baseline `489c74df3fdee0cad5b31b74dbf5c527e3b53fe5`, giữ nguyên contract đã đối chiếu.

## Danh sách increment

| Mã | Kết quả chính | Phụ thuộc | Trạng thái |
| --- | --- | --- | --- |
| RD-00A | Executable thử nghiệm wgpu, grid nhập mẫu và egui_kittest/snapshot đầu tiên | Thiết kế đã duyệt | IMPLEMENTED · [Bằng chứng](rd-00a.md) |
| RD-00B | Snapshot contract có provenance; xác minh scalar, auth, feature gate, fingerprint và recovery | Thiết kế đã duyệt; có thể song song RD-00A | VERIFIED · [Bằng chứng](rd-00b.md) |
| RD-01A | Shell có docking, tab/split/resize, focus/shortcut và test hành vi | RD-00A | IMPLEMENTED · [Bằng chứng](rd-01a.md) |
| RD-01B | Layout có version, nháp bền vững, đóng tab, reset và phục hồi sau restart | RD-01A; quy tắc owner/ID từ RD-00B | VERIFIED · [Bằng chứng](rd-01b.md) |
| RD-02A | Session và HTTP adapter đúng protocol cookie/Bearer, headers, errors và DTO | RD-00B, RD-01A | VERIFIED · [Bằng chứng](rd-02a.md) |
| RD-02B | Pending write bền vững; WEB4/WEB5; UNKNOWN; phân biệt readback Catalog/Security | RD-01B, RD-02A | VERIFIED · [Bằng chứng](rd-02b.md) |
| RD-03 | Danh mục hàng hóa qua API thật: list, search, lookup, create/update/active | RD-02A, RD-02B | VERIFIED · [Bằng chứng](rd-03.md) |
| RD-04 | Danh mục kho và khách hàng; tái sử dụng form/list/lookup | RD-03 | VERIFIED · [Bằng chứng](rd-04.md) |
| RD-05 | Nhập hàng nhiều dòng; nháp máy/server; chốt và đối soát | RD-04, RD-02B | VERIFIED · [Bằng chứng](rd-05.md) |
| RD-06 | Bán hàng: bàn phím, đơn giá, hàng tặng, dòng trùng và recovery | RD-05 | VERIFIED · [Bằng chứng](rd-06.md) |
| RD-07 | In chứng từ, đóng gói, nâng cấp và chẩn đoán vận hành | RD-05; RD-06 cho phạm vi Sales | VERIFIED · [Bằng chứng](rd-07.md) |
| RD-BUILD-01A | Profile build nhẹ, đo và dọn compiler output có phạm vi, đưa mã live harness vào Git | RD-07 | IMPLEMENTED · [Bằng chứng](rd-build-01.md) |
| RD-BUILD-01B | Gom integration test desktop theo phạm vi và đối chiếu tất cả ca | RD-BUILD-01A | IMPLEMENTED · [Ánh xạ và bằng chứng](rd-build-01.md) |

RD-00A/RD-00B là thí nghiệm kiểm chứng có phạm vi hẹp. Khi giữ lại mã thí nghiệm, phải đưa nó qua ranh giới và kiểm tra của increment sản phẩm sở hữu phần đó. Không coi demo dùng API giả là chức năng nghiệp vụ đã chạy được.

## Nhóm bàn giao

1. **Nền tảng:** RD-00A/B đến RD-02A/B. Có shell docking, tự động hóa UI, nháp qua restart và kết nối/khôi phục theo contract.
2. **Nhập hàng sử dụng được:** RD-03, RD-04, RD-05. Người dùng tạo danh mục, nhập phiếu, lưu/chốt và tìm lại từ server.
3. **Bán hàng và vận hành:** RD-06, RD-07. Hoàn thiện luồng Sales, báo cáo/in và nâng cấp ứng dụng.

Bản release Windows có thể tải/chạy phải xuất hiện từ RD-01A và được duy trì trong các increment sau. RD-07 hoàn thiện vận hành; không trì hoãn toàn bộ việc đóng gói tới cuối roadmap.

## Quy tắc cập nhật trạng thái và bằng chứng

- `NOT_STARTED`: chưa triển khai increment; tài liệu đã duyệt không đổi trạng thái này.
- `IN_PROGRESS`: đang có thay đổi triển khai và còn đầu việc trong phạm vi.
- `IMPLEMENTED`: có source theo phạm vi; chưa đồng nghĩa mọi kiểm chứng đã chạy.
- `VERIFIED`: các kiểm tra áp dụng đã chạy trên HEAD được nêu, kèm kết quả và giới hạn môi trường.
- `COMPLETE`: source đã tích hợp, điều kiện hoàn tất của increment đã đạt và có liên kết bằng chứng. Không suy diễn nghiệm thu máy khách/Production từ CI.
- `BLOCKED`: ghi rõ kiểm tra hoặc công việc được yêu cầu đang bị chặn, nguyên nhân và bước xử lý. Test chưa chạy ghi `NOT_RUN`; skip hoặc bộ lọc không tìm thấy test không phải PASS.

Mỗi increment liên kết một record trong PR hoặc artifact: base/final HEAD, môi trường, lệnh, số test thực chạy, kết quả, phát hiện review và hạn chế còn liên quan. Bảng này chỉ giữ trạng thái và đường dẫn record; không tạo chuỗi commit chỉ để chép lại bằng chứng.

Kiểm thử phát triển thường xuyên thuộc **A**. Phiên dùng thử trên laptop **B** được thực hiện khi Owner yêu cầu; không tự phát sinh điều kiện B sau mỗi PR hoặc merge. Kiểm tra Windows/GPU/IME trong A vẫn được chọn khi cần để chứng minh thay đổi liên quan. Kết quả của MyDmsVn-Vps không tự trở thành bằng chứng PASS cho RustDesktop.

## Mở rộng sau MVP khi có nhu cầu cụ thể

- Native multi-window: tab trở thành cửa sổ Windows độc lập và đi qua nhiều màn hình/DPI; docking trong một cửa sổ chính đã thuộc RD-01.
- WEB6 resend: chỉ khi triển khai trọn contract/cấu hình và luồng người dùng tương ứng; không bật tự động do có timeout hoặc 404.
- Persistent sign-in, thiết bị chuyên dụng, in im lặng hoặc đồng bộ realtime.
- Offline chốt chứng từ là thay đổi kiến trúc/nghiệp vụ riêng; không thuộc baseline chỉ lưu nháp.

## Lịch sử khởi tạo

- **01/12/2026:** Owner duyệt phương án wgpu, docking sớm, egui_kittest từ đầu, offline chỉ nháp và backend MyDmsVn-Vps; yêu cầu tạo roadmap và commit vào `chung6a8m/MyDmsVn.RustDesktop`. Bản ghi này hoàn tất tài liệu khởi tạo, chưa khởi động RD-00A/B.
