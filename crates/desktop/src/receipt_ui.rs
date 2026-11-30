use api_client::{receipt::ReceiptCapabilities, transport::ClientError};
use client_core::{
    catalog::ReferenceCatalog,
    drafts::{DraftBody, LineId, StoredDraft},
    products::ProductViewKey,
    receipt::{
        MAX_RECEIPT_LINES, ReceiptDraft, ReceiptField, ReceiptInputError, ReceiptReference,
        ReceiptServerBaseline,
    },
};
use egui::{Button, Id, TextEdit, Ui};
use tokio::sync::oneshot;

use crate::{
    catalog_ui::CatalogPicker,
    document_grid::{DocumentGrid, EditableRow, GridError, GridOptions, RowAction},
    document_picker::TextPicker,
    network_admission::poll_reply,
    receipt_workflow::{ReceiptAction, ReceiptResult},
};

mod history;
mod io;

use history::History;
pub(crate) use io::{ReceiptExecutor, ReceiptServices, ReceiptWiring};
use io::{References, Request};

pub(crate) const BUSY: &str = "Ứng dụng đang bận. Vui lòng thử lại.";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Pick {
    Warehouse,
    Employee,
    Product(LineId),
}

struct Writing {
    key: ProductViewKey,
    reply: oneshot::Receiver<ReceiptResult>,
}

struct PostConfirmation {
    key: ProductViewKey,
    revision: u64,
    receipt_id: i64,
}

pub(crate) struct ReceiptEditorInput<'a> {
    pub(crate) receipt: &'a mut ReceiptDraft,
    pub(crate) stored: Option<&'a StoredDraft>,
    pub(crate) services: Option<&'a ReceiptServices<'a>>,
}

pub(crate) struct ReceiptUi {
    grid: DocumentGrid,
    controls: Vec<Id>,
    previous_focus: Option<Id>,
    view: Option<ProductViewKey>,
    checking: Option<
        oneshot::Receiver<Result<ReceiptCapabilities, api_client::transport::RequestFailure>>,
    >,
    permissions: Option<ReceiptCapabilities>,
    permission_status: Option<&'static str>,
    picker: Option<Pick>,
    warehouse: CatalogPicker,
    references: TextPicker,
    show_validation: bool,
    writing: Option<Writing>,
    confirming: Option<PostConfirmation>,
    status: Option<&'static str>,
    conflict: bool,
    needs_reload: bool,
    reloading: Option<oneshot::Receiver<bool>>,
    history: History,
}

impl Default for ReceiptUi {
    fn default() -> Self {
        Self {
            grid: DocumentGrid::default(),
            controls: Vec::new(),
            previous_focus: None,
            view: None,
            checking: None,
            permissions: None,
            permission_status: None,
            picker: None,
            warehouse: CatalogPicker::new(ReferenceCatalog::Warehouse),
            references: TextPicker::default(),
            show_validation: false,
            writing: None,
            confirming: None,
            status: None,
            conflict: false,
            needs_reload: false,
            reloading: None,
            history: History::default(),
        }
    }
}

impl ReceiptUi {
    pub(crate) fn owns_focus(&self, id: Id) -> bool {
        self.controls.contains(&id)
            || self.references.owns_focus(id)
            || self.warehouse.owns_focus(id)
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        restore_focus: bool,
        input: ReceiptEditorInput<'_>,
    ) -> Id {
        let ReceiptEditorInput {
            receipt,
            stored,
            services,
        } = input;
        self.update(services);
        self.controls.clear();
        let posted = matches!(
            receipt.baseline(),
            Some(ReceiptServerBaseline::Posted { .. })
        );
        let editable = !posted && self.writing.is_none();
        let date = self.show_header(ui, id, receipt, editable, services.is_some());

        let errors = if self.show_validation {
            receipt.validate_submission().err().unwrap_or_default()
        } else {
            Vec::new()
        };
        let add = ui.add_enabled(
            editable && receipt.lines.len() < MAX_RECEIPT_LINES,
            Button::new("Thêm dòng"),
        );
        self.controls.push(add.id);
        if add.clicked()
            && let Some(line) = receipt.add_line()
        {
            self.grid.focus_new(line);
        }
        let row_errors: Vec<_> = errors
            .iter()
            .filter_map(|error| {
                error.line.map(|line| GridError {
                    line,
                    column: match error.field {
                        ReceiptField::Quantity => Some(0),
                        ReceiptField::UnitCost => Some(1),
                        _ => None,
                    },
                    text: field_error(error.field),
                })
            })
            .collect();
        let mut rows: Vec<_> = receipt
            .lines
            .iter_mut()
            .map(|line| EditableRow {
                id: line.id,
                product_label: line
                    .product
                    .as_ref()
                    .map(|product| product.label.clone())
                    .or_else(|| {
                        line.legacy_product_text
                            .as_ref()
                            .map(|legacy| format!("Chọn lại · {legacy}"))
                    })
                    .unwrap_or_else(|| "Chọn sản phẩm".into()),
                quantity: &mut line.quantity,
                unit_value: &mut line.unit_cost,
                gift: None,
            })
            .collect();
        if let Some(action) = self.grid.show(
            ui,
            id.with("receipt-lines"),
            &mut rows,
            GridOptions {
                editable,
                picking: editable && services.is_some(),
                errors: &row_errors,
                controls: &mut self.controls,
                unit_label: "Đơn giá nhập",
                gifts: false,
            },
        ) {
            self.row_action(receipt, action);
        }
        ui.label(receipt.preview_total().map_or_else(
            || "Chưa tính được tổng xem trước.".to_owned(),
            |total| format!("Tổng xem trước · {total}"),
        ));
        show_errors(ui, receipt, &errors);

        let ready = stored.filter(|snapshot| matches!(&snapshot.draft.body, DraftBody::Receipt(draft) if draft.as_ref() == receipt));
        self.actions(ui, receipt, ready, services);
        self.show_confirmation(ui.ctx(), id, receipt, ready, services);
        self.show_pickers(ui.ctx(), id, receipt, services);
        if let Some(status) = self.status {
            ui.label(status);
        }
        if self.needs_reload {
            let reload = ui.add_enabled(
                services.is_some() && ready.is_some() && self.reloading.is_none(),
                Button::new("Tải trạng thái nháp đã lưu"),
            );
            self.controls.push(reload.id);
            if reload.clicked()
                && let Some((services, expected)) = services.zip(ready)
            {
                let (request, response) = oneshot::channel();
                if services
                    .port
                    .submit(Request::Reload(Box::new(expected.clone()), request))
                {
                    self.reloading = Some(response);
                } else {
                    self.status = Some(BUSY);
                }
            }
        }
        if let Some(services) =
            services.filter(|_| self.permissions.as_ref().is_some_and(|grants| grants.read))
        {
            self.history.show(ui.ctx(), id, services);
        }
        if restore_focus {
            let focus = self
                .previous_focus
                .filter(|focus| self.owns_focus(*focus))
                .unwrap_or(date);
            ui.memory_mut(|memory| memory.request_focus(focus));
        }
        if let Some(focused) = ui.memory(|memory| memory.focused())
            && self.owns_focus(focused)
        {
            self.previous_focus = Some(focused);
        }
        date
    }

    fn show_header(
        &mut self,
        ui: &mut Ui,
        id: Id,
        receipt: &mut ReceiptDraft,
        editable: bool,
        online: bool,
    ) -> Id {
        let date = ui
            .horizontal_wrapped(|ui| {
                ui.label("Ngày chứng từ");
                ui.add(
                    TextEdit::singleline(&mut receipt.receipt_date)
                        .id(id.with("receipt-date"))
                        .interactive(editable)
                        .desired_width(105.0)
                        .hint_text("yyyy-mm-dd"),
                )
                .accessible_name("Ngày chứng từ")
            })
            .inner;
        self.controls.push(date.id);
        ui.horizontal_wrapped(|ui| {
            let warehouse = ui.add_enabled(editable && online, Button::new("Chọn kho"));
            self.controls.push(warehouse.id);
            if warehouse.clicked() {
                self.open_picker(Pick::Warehouse);
            }
            if let Some(warehouse) = &receipt.warehouse {
                ui.label(&warehouse.label);
            }
            let employee = ui.add_enabled(editable && online, Button::new("Chọn nhân viên"));
            self.controls.push(employee.id);
            if employee.clicked() {
                self.open_picker(Pick::Employee);
            }
            if let Some(employee) = &receipt.employee {
                ui.label(&employee.label);
            }
        });
        let mut note = receipt.note.clone().unwrap_or_default();
        let response = ui
            .horizontal_wrapped(|ui| {
                ui.label("Ghi chú");
                ui.add(
                    TextEdit::singleline(&mut note)
                        .id(id.with("receipt-note"))
                        .interactive(editable),
                )
                .accessible_name("Ghi chú")
            })
            .inner;
        self.controls.push(response.id);
        // Untouched empty and absent notes have distinct wire meaning.
        if response.changed() {
            receipt.note = (!note.is_empty()).then_some(note);
        }
        date.id
    }

    fn open_picker(&mut self, next: Pick) {
        if self.picker != Some(next) {
            self.references = TextPicker::default();
        }
        self.picker = Some(next);
    }

    fn row_action(&mut self, receipt: &mut ReceiptDraft, action: RowAction) {
        match action {
            RowAction::Choose(id) => self.open_picker(Pick::Product(id)),
            RowAction::Move(id, target) => {
                receipt.move_line(id, target);
            }
            RowAction::Remove(id) => {
                if receipt.remove_line(id) && self.picker == Some(Pick::Product(id)) {
                    self.picker = None;
                    self.references = TextPicker::default();
                }
            }
        }
    }

    fn show_pickers(
        &mut self,
        context: &egui::Context,
        id: Id,
        receipt: &mut ReceiptDraft,
        services: Option<&ReceiptServices<'_>>,
    ) {
        let Some(target) = self.picker else { return };
        let mut open = true;
        let title = match target {
            Pick::Warehouse => "Kho của phiếu nhập",
            Pick::Employee => "Nhân viên của phiếu nhập",
            Pick::Product(_) => "Sản phẩm của dòng đang chọn",
        };
        let response = egui::Window::new(title)
            .id(id.with("receipt-reference"))
            .open(&mut open)
            .show(context, |ui| {
                if target == Pick::Warehouse {
                    let chosen = self.warehouse.show(
                        ui,
                        id.with("warehouse-picker"),
                        services.and_then(|services| services.catalog.as_ref()),
                    )?;
                    let option = self
                        .warehouse
                        .confirmed_option()
                        .filter(|option| option.key == chosen)?;
                    Some(ReceiptReference {
                        id: chosen.id(),
                        label: format!("{} · {}", option.name, option.code),
                    })
                } else {
                    let kind = if target == Pick::Employee {
                        References::Employee
                    } else {
                        References::Product
                    };
                    self.references.show(
                        ui,
                        id.with(("reference-picker", target)),
                        services.map(|services| &services.view),
                        |text, reply| {
                            services.is_some_and(|services| {
                                services.port.submit(Request::References(kind, text, reply))
                            })
                        },
                    )
                }
            });
        if let Some(selected) = response.and_then(|response| response.inner).flatten() {
            match target {
                Pick::Warehouse => receipt.warehouse = Some(selected),
                Pick::Employee => receipt.employee = Some(selected),
                Pick::Product(id) => {
                    if let Some(line) = receipt.lines.iter_mut().find(|line| line.id == id) {
                        line.product = Some(selected);
                        line.legacy_product_text = None;
                    }
                }
            }
            open = false;
        }
        if !open {
            self.picker = None;
        }
    }

    fn update(&mut self, services: Option<&ReceiptServices<'_>>) {
        let view = services.map(|services| &services.view);
        if self.view.as_ref() != view {
            self.view = view.cloned();
            self.permissions = None;
            self.checking = None;
            self.permission_status = None;
            self.confirming = None;
            self.history = History::default();
            self.references = TextPicker::default();
            self.picker = None;
            self.reloading = None;
            if let Some(services) = services {
                self.check(services);
            }
        }
        if let Some(result) = poll_reply(&mut self.checking) {
            match result {
                Some(Ok(grants)) => self.permissions = Some(grants),
                Some(Err(error)) => self.permission_status = Some(read_status(error.error)),
                None => self.permission_status = Some("Không kiểm tra được quyền phiếu nhập."),
            }
        }
        if let Some(result) = poll_reply(&mut self.reloading) {
            self.needs_reload = result != Some(true);
            self.status = Some(if self.needs_reload {
                "Không tải được bản nháp đã lưu."
            } else {
                "Đã tải trạng thái nháp đã lưu."
            });
        }
        if let Some(writing) = &mut self.writing {
            let result = match writing.reply.try_recv() {
                Ok(result) => result,
                Err(oneshot::error::TryRecvError::Empty) => return,
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.writing = None;
                    self.needs_reload = true;
                    self.status = Some("UNKNOWN · Kiểm tra thao tác ghi trong mục đối soát.");
                    return;
                }
            };
            let current = view == Some(&writing.key);
            self.writing = None;
            if current {
                self.finish(result);
            } else {
                self.needs_reload =
                    matches!(result, ReceiptResult::Saved(_) | ReceiptResult::Unavailable);
                self.status = Some("Phiên đã thay đổi. Kiểm tra bản nháp cục bộ và mục đối soát.");
            }
        }
    }

    fn check(&mut self, services: &ReceiptServices<'_>) {
        let (request, reply) = oneshot::channel();
        if services.port.submit(Request::Permissions(request)) {
            self.checking = Some(reply);
            self.permission_status = None;
        } else {
            self.permission_status = Some(BUSY);
        }
    }

    fn finish(&mut self, result: ReceiptResult) {
        self.status = Some(match result {
            ReceiptResult::Saved(stored) => {
                self.conflict = false;
                self.needs_reload = false;
                match stored.draft.body {
                    DraftBody::Receipt(ref receipt)
                        if matches!(
                            receipt.baseline(),
                            Some(ReceiptServerBaseline::Posted { .. })
                        ) =>
                    {
                        "Đã ghi sổ phiếu nhập."
                    }
                    _ => "Đã lưu nháp trên máy chủ.",
                }
            }
            ReceiptResult::NotSent(error) => {
                if error.is_some_and(|failure| {
                    matches!(
                        failure.error,
                        ClientError::Forbidden | ClientError::AuthenticationRequired
                    )
                }) {
                    self.permissions = None;
                }
                if error.is_none() {
                    self.needs_reload = true;
                }
                "Chưa gửi thao tác. Bản nháp cục bộ vẫn còn."
            }
            ReceiptResult::Uncertain { error, .. } => {
                self.conflict = error.is_some_and(|failure| failure.error == ClientError::Conflict);
                if error.is_some_and(|failure| failure.error == ClientError::Forbidden) {
                    self.permissions = None;
                }
                if self.conflict {
                    "Phiếu trên máy chủ đã thay đổi. Đối chiếu dữ liệu và kiểm tra mục đối soát."
                } else {
                    "UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi."
                }
            }
            ReceiptResult::Fenced => "Có thao tác đang chờ đối soát. Thao tác ghi đang bị khóa.",
            ReceiptResult::Unavailable => {
                self.needs_reload = true;
                "Chưa xác minh được lưu trữ. Kiểm tra bản nháp và mục đối soát."
            }
            ReceiptResult::InvalidDraft => {
                self.show_validation = true;
                "Bản nháp chưa đủ điều kiện gửi."
            }
        });
    }

    fn actions(
        &mut self,
        ui: &mut Ui,
        receipt: &ReceiptDraft,
        stored: Option<&StoredDraft>,
        services: Option<&ReceiptServices<'_>>,
    ) {
        let posted = matches!(
            receipt.baseline(),
            Some(ReceiptServerBaseline::Posted { .. })
        );
        match receipt.baseline() {
            Some(ReceiptServerBaseline::Posted {
                receipt_id,
                posted_at_utc,
            }) => {
                ui.label(format!("Đã ghi sổ · ID {receipt_id} · {posted_at_utc}"));
            }
            Some(ReceiptServerBaseline::Draft {
                receipt_id,
                version,
                ..
            }) => {
                ui.label(format!(
                    "Nháp máy chủ · ID {receipt_id} · phiên bản {version}"
                ));
            }
            None => {
                ui.label("Nháp cục bộ");
            }
        }
        if !posted && stored.is_none() {
            ui.label("Lưu bản nháp cục bộ trước khi gửi.");
        }
        if self.checking.is_some() {
            ui.label("Đang kiểm tra quyền phiếu nhập…");
        }
        if let Some(status) = self.permission_status {
            ui.label(status);
        }
        if let Some(services) = services {
            if self.permissions.is_none()
                && self.checking.is_none()
                && ui.button("Kiểm tra lại quyền phiếu nhập").clicked()
            {
                self.check(services);
            }
            if let Some(grants) = &self.permissions
                && (!grants.write || !grants.post)
            {
                ui.label(match (grants.write, grants.post) {
                    (false, false) => {
                        "Tài khoản hiện tại không có quyền lưu hoặc ghi sổ phiếu nhập."
                    }
                    (true, false) => "Tài khoản hiện tại không có quyền ghi sổ phiếu nhập.",
                    _ => "Tài khoản hiện tại không có quyền lưu nháp lên máy chủ.",
                });
            }
        } else {
            ui.label("Cần phiên hiện hành để truy cập máy chủ.");
        }

        let granted = self.permissions.as_ref();
        let writable = services.is_some_and(|services| services.fence_clear)
            && !posted
            && self.writing.is_none()
            && !self.needs_reload;
        let synced = receipt.is_synced();
        let mut save = false;
        let mut post = false;
        ui.horizontal_wrapped(|ui| {
            let save_button = ui.add_enabled(
                writable
                    && stored.is_some()
                    && !synced
                    && granted.is_some_and(|grants| grants.write),
                Button::new("Lưu lên máy chủ"),
            );
            let post_button = ui.add_enabled(
                writable && stored.is_some() && synced && granted.is_some_and(|grants| grants.post),
                Button::new("Ghi sổ phiếu nhập"),
            );
            self.controls.extend([save_button.id, post_button.id]);
            save = save_button.clicked();
            post = post_button.clicked();

            let read = services.is_some() && granted.is_some_and(|grants| grants.read);
            let recent = ui.add_enabled(read, Button::new("Các phiếu nhập gần đây"));
            self.controls.push(recent.id);
            if recent.clicked()
                && let Some(services) = services
            {
                self.history.open_page(services);
            }
            if let Some(receipt_id) = receipt.baseline().map(ReceiptServerBaseline::receipt_id) {
                let compare = ui.add_enabled(
                    read,
                    Button::new(if self.conflict {
                        "Đối chiếu với máy chủ"
                    } else {
                        "Xem phiếu trên máy chủ"
                    }),
                );
                self.controls.push(compare.id);
                if compare.clicked()
                    && let Some(services) = services
                {
                    self.history.open_detail(services, receipt_id);
                }
            }
        });
        if self.writing.is_some() {
            ui.label("Đang chờ xác nhận từ máy chủ…");
        }
        if let Some((services, stored)) = services.zip(stored) {
            if save {
                if receipt.validate_submission().is_ok() {
                    self.submit(services, stored, ReceiptAction::SaveServer);
                } else {
                    self.show_validation = true;
                }
            }
            if post
                && let Some(ReceiptServerBaseline::Draft { receipt_id, .. }) = receipt.baseline()
            {
                self.confirming = Some(PostConfirmation {
                    key: services.view.clone(),
                    revision: stored.revision,
                    receipt_id: *receipt_id,
                });
            }
        }
    }

    fn show_confirmation(
        &mut self,
        context: &egui::Context,
        id: Id,
        receipt: &ReceiptDraft,
        stored: Option<&StoredDraft>,
        services: Option<&ReceiptServices<'_>>,
    ) {
        let Some(confirmed) = &self.confirming else {
            return;
        };
        let Some((services, stored)) = services.zip(stored).filter(|(services, stored)| {
            services.view == confirmed.key
                && services.fence_clear
                && stored.revision == confirmed.revision
                && receipt.is_synced()
                && self.writing.is_none()
                && !self.needs_reload
                && self.permissions.as_ref().is_some_and(|grants| grants.post)
        }) else {
            self.confirming = None;
            return;
        };
        let dialog = egui::Modal::new(id.with("confirm-receipt-post")).show(context, |ui| {
            ui.strong("Xác nhận ghi sổ phiếu nhập");
            ui.label(format!(
                "Phiếu nhập ID {} · {} dòng",
                confirmed.receipt_id,
                receipt.lines.len()
            ));
            ui.horizontal(|ui| {
                if ui.button("Hủy ghi sổ").clicked() {
                    ui.close();
                }
                ui.button("Xác nhận ghi sổ").clicked()
            })
            .inner
        });
        if dialog.inner {
            self.confirming = None;
            self.submit(services, stored, ReceiptAction::Post);
        } else if dialog.should_close() {
            self.confirming = None;
        }
    }

    fn submit(
        &mut self,
        services: &ReceiptServices<'_>,
        stored: &StoredDraft,
        action: ReceiptAction,
    ) {
        if self.writing.is_some() || !services.fence_clear || self.needs_reload {
            return;
        }
        let (request, reply) = oneshot::channel();
        if services
            .port
            .submit(Request::Write(Box::new(stored.clone()), action, request))
        {
            self.writing = Some(Writing {
                key: services.view.clone(),
                reply,
            });
            self.status = None;
            self.picker = None;
            self.show_validation = false;
        } else {
            self.status = Some(BUSY);
        }
    }
}

pub(crate) fn read_status(error: ClientError) -> &'static str {
    match error {
        ClientError::Forbidden => "Máy chủ từ chối quyền truy cập.",
        ClientError::Network => "Không kết nối được máy chủ.",
        _ => "Không đọc được dữ liệu từ máy chủ.",
    }
}

fn show_errors(ui: &mut Ui, receipt: &ReceiptDraft, errors: &[ReceiptInputError]) {
    if errors.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(format!("Kiểm tra {} lỗi", errors.len()))
        .default_open(true)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(105.0)
                .show(ui, |ui| {
                    for error in errors {
                        if let Some(index) = error
                            .line
                            .and_then(|id| receipt.lines.iter().position(|line| line.id == id))
                        {
                            ui.label(format!("Dòng {} · {}", index + 1, field_error(error.field)));
                        } else {
                            ui.label(field_error(error.field));
                        }
                    }
                });
        });
}

fn field_error(field: ReceiptField) -> &'static str {
    match field {
        ReceiptField::Date => "Nhập ngày chứng từ hợp lệ.",
        ReceiptField::Warehouse => "Chọn kho.",
        ReceiptField::Employee => "Chọn nhân viên.",
        ReceiptField::Note => "Kiểm tra ghi chú.",
        ReceiptField::Lines => "Phiếu cần từ 1 đến 200 dòng.",
        ReceiptField::Product => "Chọn sản phẩm.",
        ReceiptField::DuplicateProduct => "Sản phẩm bị trùng.",
        ReceiptField::Quantity => "Nhập số lượng dương với tối đa 4 chữ số thập phân.",
        ReceiptField::UnitCost => "Nhập đơn giá không âm với tối đa 4 chữ số thập phân.",
    }
}

#[cfg(test)]
mod tests;
