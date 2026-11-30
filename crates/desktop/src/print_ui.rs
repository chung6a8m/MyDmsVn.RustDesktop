use client_core::products::ProductViewKey;
use egui::{Button, Id, Ui};
use tokio::sync::oneshot;

use crate::{
    network_admission::poll_reply,
    printing::{PrintDocument, PrintIdentity, PrintPage},
    printing_runtime::{PrintFailure, PrinterChoice},
};

pub(crate) enum PrintRequest {
    Printers(oneshot::Sender<Result<Vec<PrinterChoice>, PrintFailure>>),
    Spool(
        Box<PrintDocument>,
        String,
        oneshot::Sender<Result<(), PrintFailure>>,
    ),
}

#[derive(Default)]
pub(crate) struct PrintUi {
    target: Option<(ProductViewKey, PrintIdentity)>,
    preview: Option<Preview>,
    printing: Option<oneshot::Receiver<Result<(), PrintFailure>>>,
    result: Option<&'static str>,
    requires_read: bool,
    revoke_detail: bool,
}

struct Preview {
    document: PrintDocument,
    page: usize,
    printers: Vec<PrinterChoice>,
    discovery: Option<oneshot::Receiver<Result<Vec<PrinterChoice>, PrintFailure>>>,
    printer: Option<String>,
    choosing: bool,
    discovery_failed: bool,
}

impl Preview {
    fn new(document: PrintDocument) -> Self {
        Self {
            document,
            page: 0,
            printers: Vec::new(),
            discovery: None,
            printer: None,
            choosing: false,
            discovery_failed: false,
        }
    }

    fn find_printers(&mut self, submit: &impl Fn(PrintRequest) -> bool) {
        let (reply, result) = oneshot::channel();
        if submit(PrintRequest::Printers(reply)) {
            self.discovery = Some(result);
            self.discovery_failed = false;
        } else {
            self.discovery_failed = true;
        }
    }

    fn poll_printers(&mut self) {
        if let Some(result) = poll_reply(&mut self.discovery) {
            match result {
                Some(Ok(printers)) => {
                    self.printers = printers;
                    self.discovery_failed = false;
                }
                _ => {
                    self.printers.clear();
                    self.discovery_failed = true;
                }
            }
            if self.selected().is_none() {
                self.printer = None;
                self.choosing = false;
            }
        }
    }

    fn selected(&self) -> Option<&str> {
        let chosen = self.printer.as_deref()?;
        self.printers
            .iter()
            .any(|printer| printer.available && printer.name == chosen)
            .then_some(chosen)
    }
}

impl PrintUi {
    pub(crate) fn busy(&self) -> bool {
        self.printing.is_some()
    }

    pub(crate) fn revoked_detail(&self) -> Option<&'static str> {
        self.result.filter(|_| self.revoke_detail)
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        view: &ProductViewKey,
        identity: PrintIdentity,
        document: impl FnOnce() -> PrintDocument,
        submit: impl Fn(PrintRequest) -> bool,
    ) {
        if !self
            .target
            .as_ref()
            .is_some_and(|(previous_view, previous)| previous_view == view && *previous == identity)
        {
            *self = Self {
                target: Some((view.clone(), identity.clone())),
                ..Self::default()
            };
        }
        if let Some(result) = poll_reply(&mut self.printing) {
            self.revoke_detail = matches!(
                result,
                Some(Err(PrintFailure::SessionChanged | PrintFailure::Forbidden))
            );
            if matches!(
                result,
                Some(Err(PrintFailure::SessionChanged
                    | PrintFailure::ChangedDocument
                    | PrintFailure::Forbidden))
            ) {
                self.requires_read = true;
                self.preview = None;
            }
            self.result = Some(match result {
                Some(Ok(())) => "Đã gửi chứng từ đến hàng đợi máy in.",
                Some(Err(failure)) => failure_label(failure),
                None => "Không nhận được trạng thái hàng đợi máy in.",
            });
        }

        if ui
            .add_enabled(
                !self.busy() && !self.requires_read,
                Button::new("Xem trước khi in"),
            )
            .clicked()
        {
            let document = document();
            if document.identity == identity {
                let mut preview = Preview::new(document);
                preview.find_printers(&submit);
                self.preview = Some(preview);
                self.result = None;
            }
        }
        if self.preview.is_none() {
            if self.busy() {
                ui.label("Đang gửi chứng từ đến máy in…");
            }
            if let Some(status) = self.result {
                ui.label(status);
            }
        }
        self.show_preview(ui.ctx(), id, &submit);
    }

    fn show_preview(
        &mut self,
        context: &egui::Context,
        id: Id,
        submit: &impl Fn(PrintRequest) -> bool,
    ) {
        let printing = self.busy();
        let Some(preview) = self.preview.as_mut() else {
            return;
        };
        preview.poll_printers();
        let modal = egui::Modal::new(id.with("print-preview")).show(context, |ui| {
            ui.set_max_width(680.0);
            ui.heading("Xem trước bản in");
            let identity = &preview.document.identity;
            ui.label(format!(
                "Nguồn dữ liệu: Chi tiết máy chủ · ID {} · phiên bản {}",
                identity.id, identity.version
            ));
            draw_pages(ui, preview);
            if preview.discovery.is_some() {
                ui.label("Đang tìm máy in…");
            } else {
                draw_printers(ui, id, preview, submit);
            }
            if printing {
                ui.label("Đang gửi chứng từ đến máy in…");
            }
            if let Some(status) = self.result {
                ui.label(status);
            }
            ui.horizontal_wrapped(|ui| {
                let close = ui.button("Đóng xem trước").clicked();
                if ui
                    .add_enabled(
                        !printing && preview.discovery.is_none() && preview.selected().is_some(),
                        Button::new("In chứng từ"),
                    )
                    .clicked()
                {
                    preview.choosing = true;
                }
                close
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            self.preview = None;
            return;
        }
        if !printing
            && preview.discovery.is_none()
            && preview.choosing
            && let Some(printer) = preview.selected()
        {
            let decision = egui::Modal::new(id.with("confirm-print")).show(context, |ui| {
                ui.strong("Xác nhận in");
                ui.label(format!("Gửi bản xem trước đến máy in {printer}?"));
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Hủy in").clicked() {
                        ui.close();
                    }
                    ui.button("Xác nhận gửi đến máy in").clicked()
                })
                .inner
            });
            if decision.inner {
                let (reply, result) = oneshot::channel();
                let admitted = submit(PrintRequest::Spool(
                    Box::new(preview.document.clone()),
                    printer.to_owned(),
                    reply,
                ));
                preview.choosing = false;
                if admitted {
                    self.printing = Some(result);
                    self.result = None;
                } else {
                    self.result = Some("Ứng dụng đang bận. Chưa gửi bản in.");
                }
            } else if decision.should_close() {
                preview.choosing = false;
            }
        }
    }
}

fn draw_pages(ui: &mut Ui, preview: &mut Preview) {
    let page_count = preview.document.pages.len();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(preview.page > 0, Button::new("Trang in trước"))
            .clicked()
        {
            preview.page -= 1;
        }
        if ui
            .add_enabled(preview.page + 1 < page_count, Button::new("Trang in sau"))
            .clicked()
        {
            preview.page += 1;
        }
        if let Some(page) = preview.document.pages.get(preview.page) {
            ui.label(page.page_mark());
        }
    });
    if let Some(page) = preview.document.pages.get(preview.page) {
        egui::ScrollArea::both()
            .id_salt(("paper", preview.page))
            .max_height(310.0)
            .show(ui, |ui| draw_page(ui, page));
    }
}

fn draw_page(ui: &mut Ui, page: &PrintPage) {
    egui::Frame::new()
        .fill(egui::Color32::WHITE)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.visuals_mut().override_text_color = Some(egui::Color32::BLACK);
            ui.strong(page.title);
            for (key, value) in &page.metadata {
                ui.label(format!("{key} {value}"));
            }
            ui.separator();
            paper_row(
                ui,
                page,
                page.columns.iter().map(|column| column.label),
                1,
                true,
            );
            for row in &page.rows {
                paper_row(
                    ui,
                    page,
                    row.cells.iter().map(String::as_str),
                    row.height,
                    false,
                );
            }
            if !page.totals.is_empty() {
                ui.separator();
                for (key, value) in &page.totals {
                    ui.label(format!("{key} {value}"));
                }
            }
        });
}

fn paper_row<'a>(
    ui: &mut Ui,
    page: &PrintPage,
    cells: impl Iterator<Item = &'a str>,
    height: usize,
    header: bool,
) {
    ui.horizontal(|ui| {
        for (column, value) in page.columns.iter().zip(cells) {
            let alignment = if column.numeric {
                egui::Align::Max
            } else {
                egui::Align::Min
            };
            ui.allocate_ui_with_layout(
                egui::vec2(f32::from(column.width) * 7.2, height.max(1) as f32 * 18.0),
                egui::Layout::top_down(alignment),
                |ui| {
                    let text = egui::RichText::new(value);
                    ui.label(if header { text.strong() } else { text });
                },
            );
        }
    });
}

fn draw_printers(
    ui: &mut Ui,
    id: Id,
    preview: &mut Preview,
    submit: &impl Fn(PrintRequest) -> bool,
) {
    if preview.discovery_failed {
        ui.label("Không đọc được danh sách máy in.");
    } else if !preview.printers.iter().any(|printer| printer.available) {
        ui.label("Không có máy in khả dụng.");
    }
    ui.horizontal_wrapped(|ui| {
        if !preview.printers.is_empty() {
            egui::ComboBox::from_id_salt(id.with("printer-choice"))
                .selected_text(preview.printer.as_deref().unwrap_or("Chọn máy in"))
                .show_ui(ui, |ui| {
                    for printer in &preview.printers {
                        let label = if printer.available {
                            printer.name.clone()
                        } else {
                            format!("{} · Không khả dụng", printer.name)
                        };
                        let row = ui.add_enabled(
                            printer.available,
                            Button::selectable(
                                preview.printer.as_ref() == Some(&printer.name),
                                label,
                            ),
                        );
                        if row.clicked() {
                            preview.printer = Some(printer.name.clone());
                        }
                    }
                })
                .response
                .accessible_name("Chọn máy in");
        }
        if ui.button("Thử tìm máy in lại").clicked() {
            preview.find_printers(submit);
        }
    });
}

fn failure_label(failure: PrintFailure) -> &'static str {
    match failure {
        PrintFailure::Cancelled => "Đã hủy in ở trình điều khiển máy in.",
        PrintFailure::Unavailable => "Máy in không khả dụng.",
        PrintFailure::SessionChanged => "Phiên đã thay đổi. Hãy mở lại chứng từ trước khi in.",
        PrintFailure::ChangedDocument => {
            "Chứng từ đã thay đổi. Đọc lại chi tiết và kiểm tra bản in."
        }
        PrintFailure::Forbidden => "Máy chủ từ chối quyền xem chứng từ để in.",
        PrintFailure::Spool => "Không gửi được chứng từ đến hàng đợi máy in.",
    }
}
