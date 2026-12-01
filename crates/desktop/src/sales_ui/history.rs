use api_client::{
    dto::{DocumentStatus, SalesCursor, SalesDetail, SalesList},
    transport::{ClientError, RequestFailure},
};
use egui::{Button, Id, Ui};
use tokio::sync::oneshot;

use crate::{
    network_admission::poll_reply,
    print_ui::{PrintRequest, PrintUi},
    printing::{PrintDocument, PrintIdentity, PrintKind},
};

use super::{BUSY, Request, SalesServices, read_status};

#[derive(Default)]
pub(super) struct History {
    open: bool,
    page: Option<SalesList>,
    reading: Option<oneshot::Receiver<Result<SalesList, RequestFailure>>>,
    detail: Option<SalesDetail>,
    reading_detail: Option<oneshot::Receiver<Result<SalesDetail, RequestFailure>>>,
    status: Option<&'static str>,
    print: PrintUi,
}

impl History {
    pub(super) fn reviewed_draft(&self, id: i64, version: &str) -> bool {
        self.detail.as_ref().is_some_and(|detail| {
            detail.sale_id.get() == id
                && detail.status == DocumentStatus::Draft
                && detail.version.as_str() == version
        })
    }

    pub(super) fn open_page(&mut self, services: &SalesServices<'_>) {
        self.open = true;
        self.load(services, None);
    }

    pub(super) fn open_detail(&mut self, services: &SalesServices<'_>, id: i64) {
        self.open = true;
        self.detail(services, id);
    }

    fn load(&mut self, services: &SalesServices<'_>, cursor: Option<SalesCursor>) {
        if self.reading.is_some() {
            return;
        }
        let (request, reply) = oneshot::channel();
        if services.port.submit(Request::History(cursor, request)) {
            self.reading = Some(reply);
            self.status = None;
        } else {
            self.status = Some(BUSY);
        }
    }

    fn detail(&mut self, services: &SalesServices<'_>, id: i64) {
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

    pub(super) fn show(&mut self, context: &egui::Context, id: Id, services: &SalesServices<'_>) {
        if let Some(result) = poll_reply(&mut self.reading) {
            match result {
                Some(Ok(page)) => self.page = Some(page),
                Some(Err(error)) => self.read_failed(error),
                None => self.status = Some("Không nhận được danh sách phiếu bán."),
            }
        }
        if let Some(result) = poll_reply(&mut self.reading_detail) {
            match result {
                Some(Ok(detail)) => self.detail = Some(detail),
                Some(Err(error)) => self.read_failed(error),
                None => self.status = Some("Không nhận được phiếu bán."),
            }
        }
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Phiếu bán trên máy chủ")
            .id(id.with("sale-history"))
            .open(&mut open)
            .default_width(510.0)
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
                            kind: PrintKind::Sales,
                            id: detail.sale_id.get(),
                            version: detail.version.as_str().to_owned(),
                        },
                        || PrintDocument::sales(detail),
                        |request: PrintRequest| services.port.submit(Request::Print(request)),
                    );
                    egui::ScrollArea::vertical()
                        .max_height(285.0)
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

    fn draw_list(&mut self, ui: &mut Ui, services: &SalesServices<'_>) -> Option<i64> {
        if self.page.is_none() && ui.button("Tải danh sách").clicked() {
            self.load(services, None);
        }
        let page = self.page.as_ref()?;
        let mut changed = None;
        ui.horizontal(|ui| {
            for (label, cursor) in [
                ("Trang trước", &page.previous_cursor),
                ("Trang sau", &page.next_cursor),
            ] {
                if ui
                    .add_enabled(
                        cursor.is_some() && self.reading.is_none(),
                        Button::new(label),
                    )
                    .clicked()
                {
                    changed = cursor.clone();
                }
            }
        });
        let opened = egui::ScrollArea::vertical()
            .id_salt("history-rows")
            .max_height(155.0)
            .show(ui, |ui| {
                let mut opened = None;
                if page.items.is_empty() {
                    ui.label("Chưa có phiếu bán để hiển thị.");
                }
                for item in &page.items {
                    if ui
                        .add_enabled(
                            self.reading_detail.is_none() && !self.print.busy(),
                            Button::new(format!(
                                "Mở {} · {} · {}",
                                item.sale_number,
                                item.sale_date.as_str(),
                                document_status(item.status)
                            )),
                        )
                        .clicked()
                    {
                        opened = Some(item.sale_id.get());
                    }
                }
                opened
            })
            .inner;
        if let Some(cursor) = changed {
            self.load(services, Some(cursor));
        }
        opened
    }
}

fn show_detail(ui: &mut Ui, detail: &SalesDetail) {
    ui.separator();
    ui.strong(format!(
        "{} · {}",
        detail.sale_number,
        document_status(detail.status)
    ));
    ui.label(format!("Ngày bán {}", detail.sale_date.as_str()));
    ui.label(format!("Phiên bản máy chủ {}", detail.version.as_str()));
    for (kind, name, id) in [
        (
            "Khách hàng",
            &detail.customer_display_name,
            detail.customer_id.get(),
        ),
        (
            "Kho",
            &detail.warehouse_display_name,
            detail.warehouse_id.get(),
        ),
        (
            "Nhân viên",
            &detail.employee_display_name,
            detail.employee_id.get(),
        ),
    ] {
        ui.label(format!(
            "{kind} {} · ID {id}",
            name.as_deref().unwrap_or("Không có tên")
        ));
    }
    if let Some(note) = &detail.note {
        ui.label(format!("Ghi chú · {note}"));
    }
    if let Some(posted) = &detail.posted_at_utc {
        ui.label(format!("Ghi sổ lúc {}", posted.as_str()));
    }
    ui.label(format!(
        "Tổng tiền máy chủ · {}",
        detail.total_amount.as_str()
    ));
    if let Some(cost) = &detail.total_cost {
        ui.label(format!("Giá vốn máy chủ · {}", cost.as_str()));
    }
    if let Some(profit) = &detail.gross_profit {
        ui.label(format!("Lãi gộp máy chủ · {}", profit.as_str()));
    }
    for line in &detail.lines {
        ui.label(format!(
            "Dòng {} · {} · SL {} · giá {} · ID dòng {}{}",
            line.line_no.get(),
            line.product_display_name
                .as_deref()
                .unwrap_or("Không có tên"),
            line.qty.as_str(),
            line.unit_price.as_str(),
            line.sale_line_id.as_str(),
            if line.is_gift { " · Hàng tặng" } else { "" },
        ));
        if let Some(unit_cost) = &line.posted_unit_cost {
            ui.label(format!("Đơn giá vốn đã ghi · {}", unit_cost.as_str()));
        }
    }
}

fn document_status(status: DocumentStatus) -> &'static str {
    match status {
        DocumentStatus::Draft => "Nháp",
        DocumentStatus::Posted => "Đã ghi sổ",
    }
}
