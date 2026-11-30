use api_client::{
    dto::{DocumentStatus, ReceiptDetail, Web3Page},
    transport::{ClientError, RequestFailure},
};
use egui::{Button, Id, Ui};
use tokio::sync::oneshot;

use crate::{
    network_admission::poll_reply,
    print_ui::{PrintRequest, PrintUi},
    printing::{PrintDocument, PrintIdentity, PrintKind},
};

use super::{BUSY, ReceiptServices, Request, io::HISTORY_PAGE_SIZE, read_status};

#[derive(Default)]
pub(super) struct History {
    open: bool,
    page: Option<Web3Page<ReceiptDetail>>,
    reading: Option<oneshot::Receiver<Result<Web3Page<ReceiptDetail>, RequestFailure>>>,
    detail: Option<ReceiptDetail>,
    reading_detail: Option<oneshot::Receiver<Result<ReceiptDetail, RequestFailure>>>,
    status: Option<&'static str>,
    print: PrintUi,
}

impl History {
    pub(super) fn open_page(&mut self, services: &ReceiptServices<'_>) {
        self.open = true;
        self.load(services, 1);
    }

    pub(super) fn open_detail(&mut self, services: &ReceiptServices<'_>, id: i64) {
        self.open = true;
        self.detail(services, id);
    }

    fn load(&mut self, services: &ReceiptServices<'_>, page: i32) {
        if self.reading.is_some() {
            return;
        }
        let (request, reply) = oneshot::channel();
        if services.port.submit(Request::History(page, request)) {
            self.reading = Some(reply);
            self.status = None;
        } else {
            self.status = Some(BUSY);
        }
    }

    fn detail(&mut self, services: &ReceiptServices<'_>, id: i64) {
        if self.reading_detail.is_some() || self.print.busy() {
            return;
        }
        let (request, reply) = oneshot::channel();
        if services.port.submit(Request::Detail(id, request)) {
            self.detail = None;
            self.print = PrintUi::default();
            self.reading_detail = Some(reply);
            self.status = None;
        } else {
            self.status = Some(BUSY);
        }
    }

    pub(super) fn show(&mut self, context: &egui::Context, id: Id, services: &ReceiptServices<'_>) {
        if let Some(result) = poll_reply(&mut self.reading) {
            match result {
                Some(Ok(page)) => self.page = Some(page),
                Some(Err(error)) => self.read_failed(error),
                None => self.status = Some("Không nhận được danh sách phiếu nhập."),
            }
        }
        if let Some(result) = poll_reply(&mut self.reading_detail) {
            match result {
                Some(Ok(detail)) => self.detail = Some(detail),
                Some(Err(error)) => self.read_failed(error),
                None => self.status = Some("Không nhận được phiếu nhập."),
            }
        }
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Phiếu nhập trên máy chủ")
            .id(id.with("receipt-history"))
            .open(&mut open)
            .default_width(490.0)
            .show(context, |ui| {
                if let Some(id) = self.draw_list(ui, services) {
                    self.detail(services, id);
                }
                if let Some(detail) = &self.detail {
                    self.print.show(
                        ui,
                        id.with("detail-print"),
                        &services.view,
                        PrintIdentity {
                            kind: PrintKind::Receipt,
                            id: detail.receipt_id.get(),
                            version: detail.version.as_str().to_owned(),
                        },
                        || PrintDocument::receipt(detail),
                        |request: PrintRequest| services.port.submit(Request::Print(request)),
                    );
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| show_detail(ui, detail));
                }
                if let Some(status) = self.status {
                    ui.label(status);
                }
                if self.reading.is_some() || self.reading_detail.is_some() {
                    ui.label("Đang đọc từ máy chủ…");
                }
            });
        self.open = open;
        if let Some(status) = self.print.revoked_detail() {
            self.page = None;
            self.detail = None;
            self.reading = None;
            self.reading_detail = None;
            self.print = PrintUi::default();
            self.status = Some(status);
            context.request_repaint();
        }
    }

    fn read_failed(&mut self, error: RequestFailure) {
        if error.error == ClientError::Forbidden {
            self.page = None;
            self.detail = None;
            self.print = PrintUi::default();
            self.reading = None;
            self.reading_detail = None;
        }
        self.status = Some(read_status(error.error));
    }

    fn draw_list(&mut self, ui: &mut Ui, services: &ReceiptServices<'_>) -> Option<i64> {
        if self.page.is_none() && ui.button("Tải danh sách").clicked() {
            self.load(services, 1);
        }
        let page = self.page.as_ref()?;
        let number = page.page_number.get();
        let last = page.total_count.as_str().parse::<i64>().unwrap_or(0);
        let can_next = number < i32::MAX && i64::from(number) * i64::from(HISTORY_PAGE_SIZE) < last;
        let mut changed = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    number > 1 && self.reading.is_none(),
                    Button::new("Trang trước"),
                )
                .clicked()
            {
                changed = Some(number - 1);
            }
            ui.label(format!("Trang {number}"));
            if ui
                .add_enabled(can_next && self.reading.is_none(), Button::new("Trang sau"))
                .clicked()
            {
                changed = Some(number + 1);
            }
        });
        let opened = egui::ScrollArea::vertical()
            .id_salt("history-rows")
            .max_height(155.0)
            .show(ui, |ui| {
                let mut opened = None;
                if page.items.is_empty() {
                    ui.label("Chưa có phiếu nhập để hiển thị.");
                }
                for item in &page.items {
                    if ui
                        .add_enabled(
                            self.reading_detail.is_none() && !self.print.busy(),
                            Button::new(format!(
                                "Mở {} · {} · {}",
                                item.receipt_number,
                                item.receipt_date.as_str(),
                                document_status(item.status)
                            )),
                        )
                        .clicked()
                    {
                        opened = Some(item.receipt_id.get());
                    }
                }
                opened
            })
            .inner;
        if let Some(page) = changed {
            self.load(services, page);
        }
        opened
    }
}

fn show_detail(ui: &mut Ui, detail: &ReceiptDetail) {
    ui.separator();
    ui.strong(format!(
        "{} · {}",
        detail.receipt_number,
        document_status(detail.status)
    ));
    ui.label(format!("Ngày chứng từ {}", detail.receipt_date.as_str()));
    ui.label(format!("Phiên bản máy chủ {}", detail.version.as_str()));
    ui.label(format!(
        "Kho {} · ID {}",
        detail
            .warehouse_display_name
            .as_deref()
            .unwrap_or("Không có tên"),
        detail.warehouse_id.get()
    ));
    ui.label(format!(
        "Nhân viên {} · ID {}",
        detail
            .employee_display_name
            .as_deref()
            .unwrap_or("Không có tên"),
        detail.employee_id.get()
    ));
    if let Some(note) = &detail.note {
        ui.label(format!("Ghi chú · {note}"));
    }
    if let Some(posted) = &detail.posted_at_utc {
        ui.label(format!("Ghi sổ lúc {}", posted.as_str()));
    }
    for line in &detail.lines {
        ui.label(format!(
            "Dòng {} · {} · SL {} · giá {} · ID dòng {}",
            line.line_number.get(),
            line.product_display_name
                .as_deref()
                .unwrap_or("Không có tên"),
            line.quantity.as_str(),
            line.unit_cost.as_str(),
            line.receipt_line_id.as_str()
        ));
    }
}

fn document_status(status: DocumentStatus) -> &'static str {
    match status {
        DocumentStatus::Draft => "Nháp",
        DocumentStatus::Posted => "Đã ghi sổ",
    }
}
