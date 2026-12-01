use api_client::{sales::SalesCapabilities, transport::ClientError};
use client_core::{
    catalog::ReferenceCatalog,
    drafts::{DraftBody, LineId, StoredDraft},
    products::ProductViewKey,
    sales::{
        MAX_SALES_LINES, SalesDraft, SalesField, SalesInputError, SalesReference,
        SalesServerBaseline,
    },
    workspace::Context as WorkspaceContext,
};
use egui::{Button, Id, TextEdit, Ui};
use tokio::sync::oneshot;

use crate::{
    catalog_ui::CatalogPicker,
    document_grid::{DocumentGrid, EditableRow, GridError, GridOptions, RowAction},
    document_picker::TextPicker,
    network_admission::poll_reply,
    sales_workflow::{SalesAction, SalesResult},
};

mod history;
mod io;

use history::History;
use io::{References, Request};
pub(crate) use io::{SalesExecutor, SalesServices, SalesWiring};

use crate::receipt_ui::{BUSY, read_status};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Pick {
    Warehouse,
    Customer,
    Employee,
    Product(LineId),
}

struct Writing {
    key: ProductViewKey,
    reply: oneshot::Receiver<SalesResult>,
}

struct PostConfirmation {
    key: ProductViewKey,
    revision: u64,
    sale_id: i64,
}

pub(crate) struct SalesEditorInput<'a> {
    pub(crate) sale: &'a mut SalesDraft,
    pub(crate) stored: Option<&'a StoredDraft>,
    pub(crate) services: Option<&'a SalesServices<'a>>,
}

pub(crate) struct SalesUi {
    grid: DocumentGrid,
    controls: Vec<Id>,
    previous_focus: Option<Id>,
    view: Option<ProductViewKey>,
    owner: Option<WorkspaceContext>,
    checking:
        Option<oneshot::Receiver<Result<SalesCapabilities, api_client::transport::RequestFailure>>>,
    permissions: Option<SalesCapabilities>,
    permission_status: Option<&'static str>,
    picker: Option<Pick>,
    warehouse: CatalogPicker,
    customer: CatalogPicker,
    references: TextPicker,
    show_validation: bool,
    writing: Option<Writing>,
    confirming: Option<PostConfirmation>,
    adoption_confirmation: Option<PostConfirmation>,
    adopting: bool,
    status: Option<&'static str>,
    conflict: bool,
    needs_reload: bool,
    reloading: Option<oneshot::Receiver<bool>>,
    history: History,
}

impl Default for SalesUi {
    fn default() -> Self {
        Self {
            grid: DocumentGrid::default(),
            controls: Vec::new(),
            previous_focus: None,
            view: None,
            owner: None,
            checking: None,
            permissions: None,
            permission_status: None,
            picker: None,
            warehouse: CatalogPicker::new(ReferenceCatalog::Warehouse),
            customer: CatalogPicker::new(ReferenceCatalog::Customer),
            references: TextPicker::default(),
            show_validation: false,
            writing: None,
            confirming: None,
            adoption_confirmation: None,
            adopting: false,
            status: None,
            conflict: false,
            needs_reload: false,
            reloading: None,
            history: History::default(),
        }
    }
}

impl SalesUi {
    pub(crate) fn owns_focus(&self, id: Id) -> bool {
        self.controls.contains(&id)
            || self.references.owns_focus(id)
            || self.warehouse.owns_focus(id)
            || self.customer.owns_focus(id)
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        restore_focus: bool,
        input: SalesEditorInput<'_>,
    ) -> Id {
        let SalesEditorInput {
            sale,
            stored,
            services,
        } = input;
        self.update(services);
        self.controls.clear();
        let posted = matches!(sale.baseline(), Some(SalesServerBaseline::Posted { .. }));
        let editable = !posted && self.writing.is_none() && self.reloading.is_none();
        let date = self.show_header(ui, id, sale, editable, services.is_some());

        let errors = if self.show_validation {
            sale.validate_submission().err().unwrap_or_default()
        } else {
            Vec::new()
        };
        let add = ui.add_enabled(
            editable && sale.lines.len() < MAX_SALES_LINES,
            Button::new("Thêm dòng"),
        );
        self.controls.push(add.id);
        if add.clicked()
            && let Some(line) = sale.add_line()
        {
            self.grid.focus_new(line);
        }
        let row_errors: Vec<_> = errors
            .iter()
            .filter_map(|error| {
                error.line.map(|line| GridError {
                    line,
                    column: match error.field {
                        SalesField::Quantity => Some(0),
                        SalesField::UnitPrice => Some(1),
                        _ => None,
                    },
                    text: field_error(error.field),
                })
            })
            .collect();
        let mut rows: Vec<_> = sale
            .lines
            .iter_mut()
            .map(|line| EditableRow {
                id: line.id,
                product_label: line
                    .product
                    .as_ref()
                    .map(|product| product.label.clone())
                    .unwrap_or_else(|| "Chọn sản phẩm".into()),
                quantity: &mut line.qty,
                unit_value: &mut line.unit_price,
                gift: Some(&mut line.is_gift),
            })
            .collect();
        if let Some(action) = self.grid.show(
            ui,
            id.with("sale-lines"),
            &mut rows,
            GridOptions {
                editable,
                picking: editable && services.is_some(),
                errors: &row_errors,
                controls: &mut self.controls,
                unit_label: "Đơn giá bán",
                gifts: true,
            },
        ) {
            self.row_action(sale, action);
        }
        ui.label(sale.preview_total().map_or_else(
            || "Chưa tính được tổng xem trước.".to_owned(),
            |total| format!("Tổng xem trước · {total}"),
        ));
        show_errors(ui, sale, &errors);

        let ready = stored.filter(|snapshot| matches!(&snapshot.draft.body, DraftBody::Sales(draft) if draft.as_ref() == sale));
        self.actions(ui, sale, ready, services);
        self.show_confirmation(ui.ctx(), id, sale, ready, services);
        self.show_adoption(ui.ctx(), id, sale, ready, services);
        self.show_pickers(ui.ctx(), id, sale, services);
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
        sale: &mut SalesDraft,
        editable: bool,
        online: bool,
    ) -> Id {
        let date = ui
            .horizontal_wrapped(|ui| {
                ui.label("Ngày bán");
                ui.add(
                    TextEdit::singleline(&mut sale.sale_date)
                        .id(id.with("sale-date"))
                        .interactive(editable)
                        .desired_width(105.0)
                        .hint_text("yyyy-mm-dd"),
                )
                .accessible_name("Ngày bán")
            })
            .inner;
        self.controls.push(date.id);
        ui.horizontal_wrapped(|ui| {
            let customer = ui.add_enabled(editable && online, Button::new("Chọn khách hàng"));
            self.controls.push(customer.id);
            if customer.clicked() {
                self.open_picker(Pick::Customer);
            }
            if let Some(customer) = &sale.customer {
                ui.label(&customer.label);
            }
            let warehouse = ui.add_enabled(editable && online, Button::new("Chọn kho"));
            self.controls.push(warehouse.id);
            if warehouse.clicked() {
                self.open_picker(Pick::Warehouse);
            }
            if let Some(warehouse) = &sale.warehouse {
                ui.label(&warehouse.label);
            }
            let employee = ui.add_enabled(editable && online, Button::new("Chọn nhân viên"));
            self.controls.push(employee.id);
            if employee.clicked() {
                self.open_picker(Pick::Employee);
            }
            if let Some(employee) = &sale.employee {
                ui.label(&employee.label);
            }
        });
        let mut note = sale.note.clone().unwrap_or_default();
        let response = ui
            .horizontal_wrapped(|ui| {
                ui.label("Ghi chú");
                ui.add(
                    TextEdit::singleline(&mut note)
                        .id(id.with("sale-note"))
                        .interactive(editable),
                )
                .accessible_name("Ghi chú")
            })
            .inner;
        self.controls.push(response.id);
        // Untouched empty and absent notes have distinct wire meaning.
        if response.changed() {
            sale.note = (!note.is_empty()).then_some(note);
        }
        date.id
    }

    fn open_picker(&mut self, next: Pick) {
        if self.picker != Some(next) {
            self.references = TextPicker::default();
        }
        self.picker = Some(next);
    }

    fn row_action(&mut self, sale: &mut SalesDraft, action: RowAction) {
        match action {
            RowAction::Choose(id) => self.open_picker(Pick::Product(id)),
            RowAction::Move(id, target) => {
                sale.move_line(id, target);
            }
            RowAction::Remove(id) => {
                if sale.remove_line(id) && self.picker == Some(Pick::Product(id)) {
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
        sale: &mut SalesDraft,
        services: Option<&SalesServices<'_>>,
    ) {
        let Some(target) = self.picker else { return };
        let mut open = true;
        let title = match target {
            Pick::Warehouse => "Kho của phiếu bán",
            Pick::Customer => "Khách hàng của phiếu bán",
            Pick::Employee => "Nhân viên của phiếu bán",
            Pick::Product(_) => "Sản phẩm của dòng đang chọn",
        };
        let response = egui::Window::new(title)
            .id(id.with("sale-reference"))
            .open(&mut open)
            .show(context, |ui| {
                if matches!(target, Pick::Warehouse | Pick::Customer) {
                    let picker = if target == Pick::Warehouse {
                        &mut self.warehouse
                    } else {
                        &mut self.customer
                    };
                    let chosen = picker.show(
                        ui,
                        id.with(("catalog-picker", target)),
                        services.and_then(|services| services.catalog.as_ref()),
                    )?;
                    let option = picker
                        .confirmed_option()
                        .filter(|option| option.key == chosen)?;
                    Some(SalesReference {
                        id: chosen.id(),
                        label: format!("{} · {}", option.name, option.code),
                    })
                } else {
                    let kind = if target == Pick::Employee {
                        References::Employee
                    } else {
                        References::Product
                    };
                    self.references
                        .show(
                            ui,
                            id.with(("reference-picker", target)),
                            services.map(|services| &services.view),
                            |text, reply| {
                                services.is_some_and(|services| {
                                    services.port.submit(Request::References(kind, text, reply))
                                })
                            },
                        )
                        .map(|picked| SalesReference {
                            id: picked.id,
                            label: picked.label,
                        })
                }
            });
        if let Some(selected) = response.and_then(|response| response.inner).flatten() {
            match target {
                Pick::Warehouse => sale.warehouse = Some(selected),
                Pick::Customer => sale.customer = Some(selected),
                Pick::Employee => sale.employee = Some(selected),
                Pick::Product(id) => {
                    if let Some(line) = sale.lines.iter_mut().find(|line| line.id == id) {
                        line.product = Some(selected);
                    }
                }
            }
            open = false;
        }
        if !open {
            self.picker = None;
        }
    }

    fn update(&mut self, services: Option<&SalesServices<'_>>) {
        let view = services.map(|services| &services.view);
        if self.view.as_ref() != view {
            if let Some(current) = view {
                if self
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner != &current.workspace)
                {
                    *self = Self::default();
                }
                self.owner = Some(current.workspace.clone());
            }
            self.view = view.cloned();
            self.permissions = None;
            self.checking = None;
            self.permission_status = None;
            self.confirming = None;
            self.adoption_confirmation = None;
            self.adopting = false;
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
                None => self.permission_status = Some("Không kiểm tra được quyền phiếu bán."),
            }
        }
        if let Some(result) = poll_reply(&mut self.reloading) {
            self.needs_reload = result != Some(true);
            self.status = Some(
                match (std::mem::take(&mut self.adopting), self.needs_reload) {
                    (true, false) => "Đã dùng bản nháp máy chủ đã đối chiếu.",
                    (true, true) => {
                        "Không thể dùng bản nháp đã đối chiếu. Nội dung hiện tại vẫn còn."
                    }
                    (false, true) => {
                        "Bản nháp đã đổi hoặc không đọc được. Nội dung đang sửa vẫn còn."
                    }
                    (false, false) => "Đã tải trạng thái nháp đã lưu.",
                },
            );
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
                    matches!(result, SalesResult::Saved(_) | SalesResult::Unavailable);
                self.status = Some("Phiên đã thay đổi. Kiểm tra bản nháp cục bộ và mục đối soát.");
            }
        }
    }

    fn check(&mut self, services: &SalesServices<'_>) {
        let (request, reply) = oneshot::channel();
        if services.port.submit(Request::Permissions(request)) {
            self.checking = Some(reply);
            self.permission_status = None;
        } else {
            self.permission_status = Some(BUSY);
        }
    }

    fn finish(&mut self, result: SalesResult) {
        self.status = Some(match result {
            SalesResult::Saved(stored) => {
                self.conflict = false;
                self.needs_reload = false;
                match stored.draft.body {
                    DraftBody::Sales(ref sale)
                        if matches!(sale.baseline(), Some(SalesServerBaseline::Posted { .. })) =>
                    {
                        "Đã ghi sổ phiếu bán."
                    }
                    _ => "Đã lưu nháp trên máy chủ.",
                }
            }
            SalesResult::NotSent(error) => {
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
            SalesResult::Uncertain { error, .. } => {
                self.conflict = error.is_some_and(|failure| failure.error == ClientError::Conflict);
                if error.is_some_and(|failure| failure.error == ClientError::Forbidden) {
                    self.permissions = None;
                }
                if self.conflict {
                    "UNKNOWN · Phiếu trên máy chủ đã thay đổi. Đối chiếu dữ liệu và kiểm tra mục đối soát."
                } else {
                    "UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi."
                }
            }
            SalesResult::Fenced => "Có thao tác đang chờ đối soát. Thao tác ghi đang bị khóa.",
            SalesResult::Unavailable => {
                self.needs_reload = true;
                "Chưa xác minh được lưu trữ. Kiểm tra bản nháp và mục đối soát."
            }
            SalesResult::InvalidDraft => {
                self.show_validation = true;
                "Bản nháp chưa đủ điều kiện gửi."
            }
        });
    }

    fn actions(
        &mut self,
        ui: &mut Ui,
        sale: &SalesDraft,
        stored: Option<&StoredDraft>,
        services: Option<&SalesServices<'_>>,
    ) {
        let posted = matches!(sale.baseline(), Some(SalesServerBaseline::Posted { .. }));
        match sale.baseline() {
            Some(SalesServerBaseline::Posted {
                sale_id,
                version,
                posted_at_utc,
                detail,
            }) => {
                ui.label(format!(
                    "Đã ghi sổ · ID {sale_id} · {posted_at_utc} · phiên bản {version}"
                ));
                if let Some(detail) = detail {
                    ui.label(format!(
                        "Doanh thu {} · Giá vốn {} · Lãi gộp {}",
                        detail.total_amount, detail.total_cost, detail.gross_profit
                    ));
                }
            }
            Some(SalesServerBaseline::Draft {
                sale_id, version, ..
            }) => {
                ui.label(format!("Nháp máy chủ · ID {sale_id} · phiên bản {version}"));
            }
            None => {
                ui.label("Nháp cục bộ");
            }
        }
        if !posted && stored.is_none() {
            ui.label("Lưu bản nháp cục bộ trước khi gửi.");
        }
        if self.checking.is_some() {
            ui.label("Đang kiểm tra quyền phiếu bán…");
        }
        if let Some(status) = self.permission_status {
            ui.label(status);
        }
        if let Some(services) = services {
            if self.permissions.is_none()
                && self.checking.is_none()
                && ui.button("Kiểm tra lại quyền phiếu bán").clicked()
            {
                self.check(services);
            }
            if let Some(grants) = &self.permissions
                && (!grants.write || !grants.post)
            {
                ui.label(match (grants.write, grants.post) {
                    (false, false) => {
                        "Tài khoản hiện tại không có quyền lưu hoặc ghi sổ phiếu bán."
                    }
                    (true, false) => "Tài khoản hiện tại không có quyền ghi sổ phiếu bán.",
                    _ => "Tài khoản hiện tại không có quyền lưu nháp lên máy chủ.",
                });
            }
        } else {
            ui.label("Cần phiên hiện hành để truy cập máy chủ.");
        }

        let granted = self.permissions.as_ref();
        if services.is_some_and(|services| !services.fence_clear)
            && granted.is_some_and(|grants| grants.write || grants.post)
        {
            ui.label("Thao tác ghi đang bị khóa. Xem mục đối soát.");
        }
        let writable = services.is_some_and(|services| services.fence_clear)
            && !posted
            && !sale.requires_review()
            && self.reloading.is_none()
            && self.writing.is_none()
            && !self.needs_reload;
        let synced = sale.is_synced();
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
                Button::new("Ghi sổ phiếu bán"),
            );
            self.controls.extend([save_button.id, post_button.id]);
            save = save_button.clicked();
            post = post_button.clicked();

            let read = services.is_some() && granted.is_some_and(|grants| grants.read);
            let recent = ui.add_enabled(read, Button::new("Các phiếu bán gần đây"));
            self.controls.push(recent.id);
            if recent.clicked()
                && let Some(services) = services
            {
                self.history.open_page(services);
            }
            if let Some(sale_id) = sale.baseline().map(SalesServerBaseline::sale_id) {
                let compare = ui.add_enabled(
                    read,
                    Button::new(if self.conflict || sale.requires_review() {
                        "Đối chiếu với máy chủ"
                    } else {
                        "Xem phiếu trên máy chủ"
                    }),
                );
                self.controls.push(compare.id);
                if compare.clicked()
                    && let Some(services) = services
                {
                    self.history.open_detail(services, sale_id);
                }
            }
        });
        if sale.requires_review() {
            let reviewed = sale.baseline().and_then(|baseline| {
                self.history
                    .reviewed_draft(baseline.sale_id(), baseline.version())
                    .then_some(baseline.sale_id())
            });
            ui.label("Đối chiếu phiên bản máy chủ trước khi tiếp tục chỉnh sửa trên máy chủ.");
            if let Some((services, stored)) = services.zip(stored)
                && let Some(sale_id) = reviewed
                && granted.is_some_and(|grants| grants.read)
            {
                let adopt = ui.add_enabled(
                    self.reloading.is_none() && self.writing.is_none(),
                    Button::new("Dùng bản nháp máy chủ đã đối chiếu"),
                );
                self.controls.push(adopt.id);
                if adopt.clicked() {
                    self.adoption_confirmation = Some(PostConfirmation {
                        key: services.view.clone(),
                        revision: stored.revision,
                        sale_id,
                    });
                }
            }
        }
        if self.adopting {
            ui.label("Đang kiểm tra và lưu bản nháp đã đối chiếu…");
        }
        if self.writing.is_some() {
            ui.label("Đang chờ xác nhận từ máy chủ…");
        }
        if let Some((services, stored)) = services.zip(stored) {
            if save {
                if sale.validate_submission().is_ok() {
                    self.submit(services, stored, SalesAction::SaveServer);
                } else {
                    self.show_validation = true;
                }
            }
            if post && let Some(SalesServerBaseline::Draft { sale_id, .. }) = sale.baseline() {
                self.confirming = Some(PostConfirmation {
                    key: services.view.clone(),
                    revision: stored.revision,
                    sale_id: *sale_id,
                });
            }
        }
    }

    fn show_confirmation(
        &mut self,
        context: &egui::Context,
        id: Id,
        sale: &SalesDraft,
        stored: Option<&StoredDraft>,
        services: Option<&SalesServices<'_>>,
    ) {
        let Some(confirmed) = &self.confirming else {
            return;
        };
        let Some((services, stored)) = services.zip(stored).filter(|(services, stored)| {
            services.view == confirmed.key
                && services.fence_clear
                && stored.revision == confirmed.revision
                && sale.is_synced()
                && self.writing.is_none()
                && !self.needs_reload
                && self.permissions.as_ref().is_some_and(|grants| grants.post)
        }) else {
            self.confirming = None;
            return;
        };
        let dialog = egui::Modal::new(id.with("confirm-sale-post")).show(context, |ui| {
            ui.strong("Xác nhận ghi sổ phiếu bán");
            ui.label(format!(
                "Phiếu bán ID {} · {} dòng",
                confirmed.sale_id,
                sale.lines.len()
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
            self.submit(services, stored, SalesAction::Post);
        } else if dialog.should_close() {
            self.confirming = None;
        }
    }

    fn show_adoption(
        &mut self,
        context: &egui::Context,
        id: Id,
        sale: &SalesDraft,
        stored: Option<&StoredDraft>,
        services: Option<&SalesServices<'_>>,
    ) {
        let Some(confirmation) = &self.adoption_confirmation else {
            return;
        };
        let Some((services, stored)) = services.zip(stored).filter(|(services, stored)| {
            services.view == confirmation.key
                && stored.revision == confirmation.revision
                && self.reloading.is_none()
                && self.writing.is_none()
                && sale.requires_review()
                && self.permissions.as_ref().is_some_and(|grants| grants.read)
                && sale.baseline().is_some_and(|baseline| {
                    baseline.sale_id() == confirmation.sale_id
                        && self
                            .history
                            .reviewed_draft(baseline.sale_id(), baseline.version())
                })
        }) else {
            self.adoption_confirmation = None;
            return;
        };
        let dialog = egui::Modal::new(id.with("confirm-reviewed-sales-draft")).show(context, |ui| {
            ui.strong("Xác nhận dùng bản nháp máy chủ");
            ui.label("Bản đã đối chiếu sẽ thay thế ngày, thông tin và các dòng trong bản nháp cục bộ.");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Giữ bản nháp cục bộ").clicked() { ui.close(); }
                ui.button("Xác nhận thay bản nháp").clicked()
            }).inner
        });
        if dialog.inner {
            self.adoption_confirmation = None;
            let (request, reply) = oneshot::channel();
            if services
                .port
                .submit(Request::Adopt(Box::new(stored.clone()), request))
            {
                self.reloading = Some(reply);
                self.adopting = true;
                self.status = None;
                self.picker = None;
            } else {
                self.status = Some(BUSY);
            }
        } else if dialog.should_close() {
            self.adoption_confirmation = None;
        }
    }

    fn submit(&mut self, services: &SalesServices<'_>, stored: &StoredDraft, action: SalesAction) {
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

fn show_errors(ui: &mut Ui, sale: &SalesDraft, errors: &[SalesInputError]) {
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
                            .and_then(|id| sale.lines.iter().position(|line| line.id == id))
                        {
                            ui.label(format!("Dòng {} · {}", index + 1, field_error(error.field)));
                        } else {
                            ui.label(field_error(error.field));
                        }
                    }
                });
        });
}

fn field_error(field: SalesField) -> &'static str {
    match field {
        SalesField::Date => "Nhập ngày chứng từ hợp lệ.",
        SalesField::Warehouse => "Chọn kho.",
        SalesField::Customer => "Chọn khách hàng.",
        SalesField::Employee => "Chọn nhân viên.",
        SalesField::Note => "Kiểm tra ghi chú.",
        SalesField::Lines => "Phiếu cần từ 1 đến 200 dòng.",
        SalesField::Product => "Chọn sản phẩm.",
        SalesField::LineIdentity => "Dòng không khớp phiên bản máy chủ.",
        SalesField::Amount => "Tổng tiền vượt giới hạn.",
        SalesField::Quantity => "Nhập số lượng dương với tối đa 4 chữ số thập phân.",
        SalesField::UnitPrice => "Nhập đơn giá không âm với tối đa 4 chữ số thập phân.",
    }
}

#[cfg(test)]
mod tests;
