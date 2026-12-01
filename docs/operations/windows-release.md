# Phát hành và vận hành MyDmsVn Desktop trên Windows

## Lấy và kiểm gói Windows x64

Mở lần chạy **Desktop CI** đã thành công của commit được duyệt trong [GitHub Actions](https://github.com/chung6a8m/MyDmsVn.RustDesktop/actions). Tải artifact `mydmsvn-desktop-v<version>-windows-x64-<commit>`. Nếu trình duyệt tải một ZIP bọc của Actions, giải nén lớp bọc để lấy ZIP phát hành và tệp `.zip.sha256` cùng tên. Ghi lại version, commit đủ 40 ký tự và URL lần chạy để có thể truy vết.

Mở PowerShell 7.3 trở lên và chạy trình kiểm tra từ checkout đáng tin cậy của repository. Đặt ZIP phát hành và tệp `.zip.sha256` cùng thư mục, rồi truyền đường dẫn và hai giá trị lấy từ lần chạy đã chọn.

```powershell
./scripts/Verify-WindowsRelease.ps1 `
  -ZipPath $zipPath `
  -ExpectedVersion $approvedVersion `
  -ExpectedCommit $approvedCommit
```

Trình kiểm tra đối chiếu SHA-256 của ZIP, danh sách đúng năm tệp gốc, checksum từng tệp, phiên bản, commit và kết quả build. Nếu cần đối chiếu thủ công, chạy `Get-FileHash -Algorithm SHA256 -LiteralPath $zipPath` và so với tệp `.zip.sha256`, sau đó kiểm các tệp đã giải nén theo `SHA256SUMS.txt`. `COMMIT.txt` ghi commit nguồn. `BUILD-EVIDENCE.json` ghi lệnh, kết quả, số test chạy/bỏ qua, phiên bản Rust, Windows của runner và thông tin lần chạy Actions. Lấy cả ZIP lẫn checksum từ lần chạy đã duyệt.

Máy chạy cần Microsoft Visual C++ Redistributable v14 x64 phù hợp với toolchain build. Nếu Windows báo thiếu `VCRUNTIME140.dll`, dùng bộ cài x64 từ Microsoft. [Microsoft Learn](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist?view=msvc-170)

Giải nén ZIP đã kiểm vào một thư mục phiên bản riêng, ví dụ `Documents\MyDmsVn\<version>-<commit ngắn>`, rồi mở `mydmsvn-desktop.exe`. Giữ `NotoSans-OFL.txt` cạnh tệp chạy. Chạy bằng tài khoản Windows dùng hàng ngày để tiếp tục dùng đúng dữ liệu cục bộ. Khi đăng nhập, điền origin HTTPS của Host và chọn cấu hình API được cấp cho môi trường. Dùng đúng origin và tài khoản để mở nháp và đối soát bản ghi của mình.

## Tạo gói ở máy A

Xem cấu hình profile, đường dẫn output và hướng dẫn đo dung lượng trước khi build tại máy. [Build và dung lượng trên Windows](windows-build-storage.md)

Workflow **Windows release package** dùng cùng quy trình với Desktop CI. Manual dispatch có thể nhận version Cargo dự kiến của bản cần đóng gói. Trên nhánh đang thử trước khi workflow có mặt ở nhánh mặc định, lấy gói từ lần chạy Desktop CI của chính commit đó. Workflow lưu artifact của lần chạy Actions.

Trên checkout sạch ở Windows x64 có Rustup và công cụ MSVC, dùng PowerShell 7.3 trở lên để chạy cùng script. `-ExpectedVersion` có thể bỏ trống để lấy version trong Cargo metadata của `mydmsvn-desktop`.

```powershell
./scripts/Package-WindowsRelease.ps1 -OutputDirectory (Join-Path $env:TEMP 'MyDmsVn-release')
```

Script kiểm tra format, Clippy nghiêm ngặt, workspace test có kết quả khác rỗng và Release build. Mỗi kiểm tra phải hoàn tất rồi script mới tạo manifest và ZIP. Dùng `./scripts/Test-WindowsReleasePackage.ps1` để kiểm thử trình xác minh trên dữ liệu giả.

Phạm vi trong manifest là các bước tự động của chính gói đó. Ghi riêng bằng chứng khi thử native, gồm mã artifact, bản Windows, adapter, font, DPI và kịch bản đã chạy. IME, đổi màn hình/DPI, RDP, máy in vật lý và Host/SQL dùng các lần chạy riêng. Laptop B chỉ dùng khi Owner yêu cầu.

## Sao lưu trước khi nâng cấp

Dữ liệu dưới `%LOCALAPPDATA%\MyDmsVn\data` thuộc tài khoản Windows hiện tại. Các tệp `workspace.sqlite3` và `pending.sqlite3` lưu nháp và các thao tác chờ đối soát. Cùng thư mục có bố cục trong `layout\` và có thể có sidecar SQLite `-wal`, `-shm`, `-journal` hoặc sidecar phát sinh trong quá trình vận hành. Thư mục giải nén bản phát hành giữ executable và bằng chứng build.

1. Lưu nháp cần giữ, xem mục **Đối soát thao tác ghi** và ghi nhận thao tác còn chờ. Đóng mọi cửa sổ rồi đợi tiến trình `mydmsvn-desktop.exe` thoát. Giữ ứng dụng dừng cho đến khi hết bước kiểm tra bản sao.
2. Chọn thư mục backup mới, riêng tư, dùng đường dẫn trực tiếp và nằm ngoài thư mục dữ liệu đang sử dụng. Chạy lệnh sau từ checkout tin cậy bằng PowerShell 7.3 trở lên.
3. Giữ cả `data\` và `BACKUP-MANIFEST.json` của bản sao. Manifest ghi tên tương đối, số byte và SHA-256 từng tệp. Bản sao chứa dữ liệu nghiệp vụ và cần cùng mức bảo vệ với dữ liệu gốc.

```powershell
$backupPath = Join-Path $env:USERPROFILE ('MyDmsVn-backup-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
./scripts/Backup-WindowsWorkspace.ps1 -Destination $backupPath
./scripts/Backup-WindowsWorkspace.ps1 -VerifyDirectory $backupPath
```

Script kiểm tra tiến trình, sao chép trọn thư mục và kiểm file gốc lẫn bản sao sau khi chép. Vì vậy nháp, bản ghi chờ, bố cục và mọi sidecar được sao lưu cùng nhau. Nếu script dừng với lỗi, giữ nguyên dữ liệu sống, xác định nguyên nhân rồi tạo một bản sao mới ở thư mục khác.

## Cập nhật và xử lý khi cần quay lui

1. Sau khi có bản sao đã kiểm, giải nén gói mới vào thư mục phiên bản khác. Giữ gói cũ và manifest tương ứng. Mở bản mới với cùng tài khoản Windows, đúng origin và đúng tài khoản MyDmsVn.
2. Kiểm tra mở được nháp, bố cục và trạng thái hàng rào ghi. Workspace hiện đọc schema SQLite v3. Khi mở dữ liệu v1/v2, ứng dụng tạo các bảng bổ sung trong giao dịch và giữ các bản nháp cùng lịch sử đối soát có sẵn. Tệp pending được quản lý độc lập.
3. Nếu cần quay lui executable, dùng phiên bản đã xác nhận hỗ trợ schema hiện tại. Bản chỉ hỗ trợ workspace v1/v2 sẽ từ chối schema v3. Giữ nguyên thư mục dữ liệu hiện tại để xử lý hoặc quay lại bản mới.
4. Nếu cần phục hồi từ backup, đóng ứng dụng, xác minh manifest, rồi giữ nguyên một bản sao của toàn bộ dữ liệu hiện tại. Làm việc với trọn bộ `data\` của cùng một bản sao để các DB và sidecar đi cùng nhau. Trước mọi thay thế dữ liệu, đối chiếu thao tác phát sinh kể từ lúc sao lưu với Owner hoặc quản trị Host. Giao dịch đã thực hiện trên máy chủ vẫn có hiệu lực sau khi phục hồi dữ liệu cục bộ.

Thao tác ghi chưa rõ vẫn giữ hàng rào qua lần mở lại. Giữ `pending.sqlite3` và sidecar để đối soát đúng operation bằng tài khoản và origin gốc. **Đặt lại bố cục** là thao tác riêng cho cấu trúc giao diện.

## Chẩn đoán cục bộ

Log ứng dụng nằm ở `%LOCALAPPDATA%\MyDmsVn\data\logs\desktop.log`. Bản kế trước nằm ở `desktop.log.1` khi ứng dụng xoay log ở ngưỡng 256 KiB. Mỗi dòng ghi số giây Unix theo UTC, version Cargo và mã sự kiện cố định cho khởi động, renderer, lỗi lưu trữ hoặc in. Khi báo lỗi, ghi version, commit, giờ xảy ra sự cố, thao tác UI và vài mã sự kiện có liên quan. Gửi log qua kênh đã được Owner chấp thuận sau khi xem lại nội dung. Cung cấp SQLite, bản nháp hay bản sao đầy đủ chỉ trong phạm vi chẩn đoán được phép.
