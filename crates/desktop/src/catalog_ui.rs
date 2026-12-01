use api_client::{
    catalog::{CatalogFieldError, CatalogPermissions},
    transport::{ClientError, RequestFailure},
};
use client_core::{
    catalog::{
        CatalogField, CatalogInputError, ReferenceCatalog, ReferenceKey, ReferenceOption,
        ReferencePicker,
    },
    products::{ProductPageQuery, ProductQueryTicket, ProductViewKey},
    workspace::Context as WorkspaceContext,
};
use egui::{Button, Id, TextEdit, Ui};
use tokio::sync::oneshot;

use crate::{
    network_admission::{MAX_TAB_READS, poll_reply},
    products_ui::{active_label, editor_field, table},
};

mod io;
pub(crate) use io::CatalogServices;
use io::{Form, Mutation, Page, Query, Request, Row, Written};

const BUSY: &str = "Ứng dụng đang bận. Vui lòng thử lại.";

struct Read {
    ticket: ProductQueryTicket,
    reply: oneshot::Receiver<Result<Page, RequestFailure>>,
}

/// Scoped catalog selector. The caller receives an ID only after explicit confirmation.
pub(crate) struct CatalogPicker {
    kind: ReferenceCatalog,
    picker: ReferencePicker,
    query: ProductPageQuery,
    quick: bool,
    page: Option<Page>,
    candidate: Option<ReferenceKey>,
    confirmed: Option<ReferenceOption>,
    view: Option<ProductViewKey>,
    owner: Option<WorkspaceContext>,
    checking: Option<oneshot::Receiver<Result<CatalogPermissions, RequestFailure>>>,
    permissions: Option<CatalogPermissions>,
    reads: Vec<Read>,
    status: Option<&'static str>,
    controls: Vec<Id>,
}

impl CatalogPicker {
    pub(crate) fn new(kind: ReferenceCatalog) -> Self {
        Self {
            kind,
            picker: ReferencePicker::new(kind),
            query: ProductPageQuery::default(),
            quick: true,
            page: None,
            candidate: None,
            confirmed: None,
            view: None,
            owner: None,
            checking: None,
            permissions: None,
            reads: Vec::new(),
            status: None,
            controls: Vec::new(),
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        services: Option<&CatalogServices<'_>>,
    ) -> Option<ReferenceKey> {
        self.sync(services);
        self.show_selection(ui, id, services)
    }

    fn show_selection(
        &mut self,
        ui: &mut Ui,
        id: Id,
        services: Option<&CatalogServices<'_>>,
    ) -> Option<ReferenceKey> {
        self.controls.clear();
        self.filters(ui, id, services, true);
        if !self.can_read() {
            return None;
        }
        if let Some(row) = self.show_rows(ui, id, true, true) {
            self.candidate = Some(row.entry.key);
        }
        if let Some(confirmed) = self.confirmed_option() {
            ui.label(format!(
                "Đã chọn {} · {} · ID {}",
                confirmed.name,
                confirmed.code,
                confirmed.key.id()
            ));
        }
        let confirm = ui.add_enabled(self.candidate.is_some(), Button::new("Xác nhận lựa chọn"));
        self.controls.push(confirm.id);
        if confirm.clicked() {
            let candidate = self.candidate?;
            let confirmed = self.picker.confirm(candidate.id())?;
            self.candidate = None;
            self.confirmed = self
                .picker
                .options()
                .iter()
                .find(|item| item.key == confirmed)
                .cloned();
            return Some(confirmed);
        }
        None
    }

    pub(crate) fn owns_focus(&self, id: Id) -> bool {
        self.controls.contains(&id)
    }

    pub(crate) fn confirmed_option(&self) -> Option<&ReferenceOption> {
        self.confirmed.as_ref().filter(|_| self.can_read())
    }

    fn can_read(&self) -> bool {
        self.view.is_some() && (self.quick || self.permissions.is_some_and(|grants| grants.read))
    }

    fn clear_results(&mut self) {
        self.picker.invalidate();
        self.page = None;
        self.candidate = None;
    }

    fn check_permissions(&mut self, services: &CatalogServices<'_>) {
        let (request, reply) = oneshot::channel();
        if services
            .port
            .submit(Request::Permissions(self.kind, request))
        {
            self.checking = Some(reply);
            self.status = None;
        } else {
            self.status = Some(BUSY);
        }
    }

    fn sync(&mut self, services: Option<&CatalogServices<'_>>) {
        let view = services.map(|services| &services.view);
        if self.view.as_ref() != view {
            if let Some(current) = view {
                if self
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner != &current.workspace)
                {
                    let quick = self.quick;
                    *self = Self::new(self.kind);
                    self.quick = quick;
                }
                self.owner = Some(current.workspace.clone());
            }
            self.view = view.cloned();
            self.clear_results();
            self.reads.clear();
            self.checking = None;
            self.permissions = None;
            self.status = None;
            if let Some(services) = services {
                if self.quick {
                    self.begin(services);
                } else {
                    self.check_permissions(services);
                }
            }
        }
        if let Some(result) = poll_reply(&mut self.checking) {
            match result {
                Some(Ok(grants)) => {
                    self.permissions = Some(grants);
                    if grants.read {
                        if let Some(services) = services {
                            self.begin(services);
                        }
                    } else {
                        self.clear_results();
                        self.confirmed = None;
                    }
                }
                Some(Err(error)) => self.status = Some(read_error(error.error)),
                None => self.status = Some("Không kiểm tra được quyền danh mục."),
            }
        }

        let mut received = Vec::new();
        self.reads.retain_mut(|read| {
            match read.reply.try_recv() {
                Ok(result) => received.push((read.ticket.clone(), Some(result))),
                Err(oneshot::error::TryRecvError::Empty) => return true,
                Err(oneshot::error::TryRecvError::Closed) => {
                    received.push((read.ticket.clone(), None))
                }
            }
            false
        });
        if let Some(view) = view {
            for (ticket, response) in received {
                if self.picker.accepts(&ticket, view) {
                    match response {
                        Some(Ok(page)) => {
                            let choices = page.rows.iter().map(|row| row.entry.clone()).collect();
                            if self.picker.apply(&ticket, view, choices) {
                                self.page = Some(page);
                            } else {
                                self.clear_results();
                                self.status = Some("Dữ liệu danh mục không hợp lệ.");
                            }
                        }
                        Some(Err(error)) => {
                            if error.error == ClientError::Forbidden {
                                self.permissions = None;
                                self.confirmed = None;
                                self.clear_results();
                            }
                            self.status = Some(read_error(error.error));
                        }
                        None => self.status = Some("Không nhận được dữ liệu danh mục."),
                    }
                }
            }
        }
    }

    fn begin(&mut self, services: &CatalogServices<'_>) -> bool {
        if !self.can_read() || self.view.as_ref() != Some(&services.view) {
            return false;
        }
        if self.reads.len() >= MAX_TAB_READS {
            self.status = Some(BUSY);
            return false;
        }
        if !self.query.is_valid() {
            self.status = Some("Kiểm tra từ khóa tìm kiếm.");
            return false;
        }
        let query = if self.quick {
            Query::Quick(self.query.search.clone())
        } else {
            Query::Page(self.query.clone())
        };
        let (request, reply) = oneshot::channel();
        if !services
            .port
            .submit(Request::Read(self.kind, query, request))
        {
            self.status = Some(BUSY);
            return false;
        }
        self.status = None;
        self.page = None;
        self.candidate = None;
        self.reads.push(Read {
            ticket: self.picker.begin(services.view.clone()),
            reply,
        });
        true
    }

    fn change_filter(&mut self) {
        self.query.page_number = 1;
        self.clear_results();
        self.status = None;
    }

    fn filters(
        &mut self,
        ui: &mut Ui,
        id: Id,
        services: Option<&CatalogServices<'_>>,
        selecting: bool,
    ) -> Id {
        let can_read = self.can_read();
        let mut run = false;
        let input_id = ui
            .horizontal_wrapped(|ui| {
                let search = ui
                    .add(
                        TextEdit::singleline(&mut self.query.search)
                            .id(id.with("search"))
                            .desired_width(180.0)
                            .hint_text("Mã hoặc tên"),
                    )
                    .accessible_name("Tìm trong danh mục");
                self.controls.push(search.id);
                if search.changed() {
                    self.change_filter();
                }
                let find = ui.add_enabled(
                    can_read && self.reads.len() < MAX_TAB_READS,
                    Button::new("Tìm kiếm"),
                );
                self.controls.push(find.id);
                run |= find.clicked();
                let filter = if selecting {
                    ui.checkbox(&mut self.quick, "Tra cứu nhanh")
                } else {
                    ui.checkbox(&mut self.query.include_inactive, "Gồm mục ngừng hoạt động")
                };
                self.controls.push(filter.id);
                if filter.changed() {
                    self.change_filter();
                    run = true;
                }
                search.id
            })
            .inner;

        if let Some(services) = services {
            if run {
                if self.quick {
                    self.checking = None;
                    self.begin(services);
                } else if self.permissions.is_none() && self.checking.is_none() {
                    self.check_permissions(services);
                } else {
                    self.begin(services);
                }
            }
            if !self.quick && self.permissions.is_none() && self.checking.is_none() {
                let retry = ui.button("Kiểm tra lại quyền danh mục");
                self.controls.push(retry.id);
                if retry.clicked() {
                    self.check_permissions(services);
                }
            }
        }

        if self.view.is_none() {
            ui.label(match self.kind {
                ReferenceCatalog::Warehouse => "Đăng nhập để xem kho.",
                ReferenceCatalog::Customer => "Đăng nhập để xem khách hàng.",
            });
        } else if self.checking.is_some() {
            ui.label("Đang kiểm tra quyền danh mục…");
        } else if !self.quick
            && let Some(grants) = self.permissions
        {
            if !grants.read {
                ui.label("Tài khoản hiện tại không có quyền xem danh mục.");
            } else if !grants.write && !selecting {
                ui.label("Tài khoản hiện tại có quyền xem.");
            }
        }
        if !self.reads.is_empty() && self.page.is_none() {
            ui.label("Đang tải danh mục…");
        }
        if let Some(status) = self.status {
            ui.label(status);
        }
        if !self.quick && can_read {
            let paging = self.paging(ui);
            if paging != 0
                && let Some(services) = services
            {
                let previous = self.query.page_number;
                self.query.page_number += paging;
                if !self.begin(services) {
                    self.query.page_number = previous;
                }
            }
        }
        input_id
    }

    fn paging(&mut self, ui: &mut Ui) -> i32 {
        let available = self.reads.len() < MAX_TAB_READS;
        let can_next = self.page.as_ref().is_some_and(|page| {
            page.number < i32::MAX && i64::from(page.number) * i64::from(page.size) < page.total
        });
        ui.horizontal(|ui| {
            let previous = ui.add_enabled(
                available && self.query.page_number > 1,
                Button::new("Trang trước"),
            );
            let next = ui.add_enabled(available && can_next, Button::new("Trang sau"));
            self.controls.extend([previous.id, next.id]);
            ui.label(format!("Trang {}", self.query.page_number));
            i32::from(next.clicked()) - i32::from(previous.clicked())
        })
        .inner
    }

    fn show_rows(&mut self, ui: &mut Ui, id: Id, choose: bool, selecting: bool) -> Option<Row> {
        let page = self.page.as_ref()?;
        if page.rows.is_empty() {
            ui.label("Không tìm thấy mục phù hợp.");
            return None;
        }
        let mut result = None;
        let selected = self.candidate.or(self.picker.selected());
        table(ui, id.with("catalog-grid"), &["Mã", "Tên", "Trạng thái"]).body(|body| {
            body.rows(25.0, page.rows.len(), |mut row| {
                let entry = &page.rows[row.index()];
                row.col(|ui| {
                    let key = entry.entry.key;
                    let choice = ui
                        .push_id(key, |ui| {
                            ui.add_enabled(
                                choose && (!selecting || entry.active),
                                Button::selectable(selected == Some(key), &entry.entry.code),
                            )
                            .accessible_name(format!(
                                "Chọn {} · {} · ID {}",
                                entry.entry.name,
                                entry.entry.code,
                                key.id()
                            ))
                        })
                        .inner;
                    self.controls.push(choice.id);
                    if choice.clicked() {
                        result = Some(entry.clone());
                    }
                });
                row.col(|ui| {
                    ui.label(&entry.entry.name);
                });
                row.col(|ui| {
                    ui.label(active_label(entry.active));
                });
            });
        });
        result
    }
}

struct Editor {
    key: Option<ReferenceKey>,
    active: Option<bool>,
    original: Form,
    form: Form,
    errors: Vec<(CatalogField, &'static str)>,
    active_error: Option<&'static str>,
    requires_review: bool,
}

impl Editor {
    fn new(form: Form) -> Self {
        Self {
            key: None,
            active: None,
            original: form.clone(),
            form,
            errors: Vec::new(),
            active_error: None,
            requires_review: false,
        }
    }

    fn saved(row: Row) -> Option<Self> {
        Some(Self {
            key: Some(row.entry.key),
            active: Some(row.active),
            ..Self::new(row.form?)
        })
    }

    fn dirty(&self) -> bool {
        self.form != self.original
    }
}

struct Write {
    view: ProductViewKey,
    result: oneshot::Receiver<Written>,
}

pub(crate) struct CatalogUi {
    picker: CatalogPicker,
    selection_mode: bool,
    editor: Option<Editor>,
    editor_nonce: u64,
    permitted_to_edit: bool,
    writing: Option<Write>,
    write_status: Option<&'static str>,
    close_blocked: bool,
    last_focus: Option<Id>,
}

impl CatalogUi {
    pub(crate) fn new(kind: ReferenceCatalog) -> Self {
        Self {
            picker: CatalogPicker {
                quick: false,
                ..CatalogPicker::new(kind)
            },
            selection_mode: false,
            editor: None,
            editor_nonce: 0,
            permitted_to_edit: false,
            writing: None,
            write_status: None,
            close_blocked: false,
            last_focus: None,
        }
    }

    pub(crate) fn owns_focus(&self, id: Id) -> bool {
        self.picker.controls.contains(&id)
    }

    pub(crate) fn dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(Editor::dirty)
    }

    pub(crate) fn request_close(&mut self) -> bool {
        self.close_blocked = self.dirty();
        !self.close_blocked
    }

    fn open(&mut self, editor: Editor) {
        self.editor_nonce += 1;
        self.editor = Some(editor);
        self.close_blocked = false;
        self.write_status = None;
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        restore_focus: bool,
        services: Option<&CatalogServices<'_>>,
    ) -> Id {
        let old_owner = self.picker.owner.clone();
        let old_view = self.picker.view.clone();
        let next = ui.toggle_value(
            &mut self.selection_mode,
            match self.picker.kind {
                ReferenceCatalog::Warehouse => "Bộ chọn kho",
                ReferenceCatalog::Customer => "Bộ chọn khách hàng",
            },
        );
        if next.changed() {
            self.picker.quick = false;
            self.picker.query.include_inactive = false;
            self.picker.change_filter();
            if let Some(services) = services {
                self.picker.begin(services);
            }
        }

        let fallback;
        if self.selection_mode {
            self.picker.show(ui, id.with("select"), services);
            self.sync_editor(old_owner.as_ref(), old_view.as_ref(), services);
            fallback = next.id;
        } else {
            self.picker.sync(services);
            self.sync_editor(old_owner.as_ref(), old_view.as_ref(), services);
            self.picker.controls.clear();
            fallback = self.picker.filters(ui, id, services, false);
            self.show_management(ui, id, services);
        }
        self.picker.controls.push(next.id);

        if services.is_none() && self.dirty() {
            ui.label("Phiên không còn hiệu lực. Nội dung đang sửa vẫn còn.");
        }
        if self.close_blocked && self.dirty() {
            ui.label("Lưu hoặc hủy thay đổi trước khi đóng tab.");
        }
        if self.writing.is_some() {
            ui.label("Đang ghi danh mục…");
        }
        if let Some(status) = self.write_status {
            ui.label(status);
        }
        if restore_focus {
            let focus = self
                .last_focus
                .filter(|focus| self.owns_focus(*focus))
                .unwrap_or(fallback);
            ui.memory_mut(|memory| memory.request_focus(focus));
        }
        if let Some(focused) = ui.memory(|memory| memory.focused())
            && self.owns_focus(focused)
        {
            self.last_focus = Some(focused);
        }
        fallback
    }

    fn sync_editor(
        &mut self,
        old_owner: Option<&WorkspaceContext>,
        old_view: Option<&ProductViewKey>,
        services: Option<&CatalogServices<'_>>,
    ) {
        let next_view = services.map(|services| &services.view);
        if next_view.is_some_and(|view| old_owner.is_some_and(|owner| owner != &view.workspace)) {
            self.editor = None;
            self.writing = None;
            self.permitted_to_edit = false;
            self.write_status = None;
        }
        if !self.dirty() && (old_view != next_view || !self.picker.can_read()) {
            self.editor = self
                .editor
                .take()
                .filter(|editor| editor.key.is_none() && old_view == next_view);
        }
        self.finish_write(services);
    }

    fn show_management(&mut self, ui: &mut Ui, id: Id, services: Option<&CatalogServices<'_>>) {
        let grants = self.picker.permissions;
        if let Some(grants) = grants {
            self.permitted_to_edit = grants.write;
        }
        let allowed = services.is_some_and(|services| services.fence_clear)
            && grants.is_some_and(|grants| grants.write)
            && self.writing.is_none();
        let can_replace = !self.dirty() && self.writing.is_none();
        if grants.is_some_and(|grants| grants.write) && !allowed && self.writing.is_none() {
            ui.label("Thao tác ghi đang bị khóa. Kiểm tra mục đối soát.");
        }
        let create = ui.add_enabled(
            allowed && can_replace,
            Button::new(match self.picker.kind {
                ReferenceCatalog::Warehouse => "Tạo kho",
                ReferenceCatalog::Customer => "Tạo khách hàng",
            }),
        );
        self.picker.controls.push(create.id);
        if create.clicked() {
            self.open(Editor::new(Form::new(self.picker.kind)));
        }
        if self.picker.can_read()
            && let Some(row) = self.picker.show_rows(ui, id, can_replace, false)
            && let Some(editor) = Editor::saved(row)
        {
            self.open(editor);
        }
        if let Some(editor) = &mut self.editor {
            let enabled = self.permitted_to_edit && self.writing.is_none();
            let writable = allowed
                && !editor.requires_review
                && (editor.key.is_none() || self.picker.can_read());
            let (mutation, cancel) = show_editor(
                ui,
                id.with(("catalog-editor", self.editor_nonce)),
                editor,
                enabled,
                writable,
                self.writing.is_none(),
                &mut self.picker.controls,
            );
            if cancel {
                self.editor = None;
                self.close_blocked = false;
            }
            if let Some(mutation) = mutation
                && let Some(services) = services
            {
                let (request, result) = oneshot::channel();
                if services.port.submit(Request::Write(mutation, request)) {
                    self.writing = Some(Write {
                        view: services.view.clone(),
                        result,
                    });
                    self.write_status = None;
                } else {
                    self.write_status = Some("Ứng dụng đang bận. Chưa gửi thao tác ghi.");
                }
            }
        }
    }

    fn finish_write(&mut self, services: Option<&CatalogServices<'_>>) {
        let Some(writing) = &mut self.writing else {
            return;
        };
        let result = match writing.result.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => Written::Unknown(None),
        };
        let current = services.filter(|services| services.view == writing.view);
        self.writing = None;
        let Some(services) = current else {
            if matches!(
                result,
                Written::Saved(_) | Written::Active(..) | Written::Unknown(_)
            ) && let Some(editor) = &mut self.editor
            {
                editor.requires_review = true;
            }
            self.write_status =
                Some("Phiên đã thay đổi. Kiểm tra trạng thái ghi trong mục đối soát.");
            return;
        };
        self.write_status = Some(match result {
            Written::Saved(row) => {
                if let Some(editor) = Editor::saved(row) {
                    self.open(editor);
                }
                self.picker.begin(services);
                "Đã lưu danh mục."
            }
            Written::Active(key, active) => {
                if let Some(editor) = self
                    .editor
                    .as_mut()
                    .filter(|editor| editor.key == Some(key))
                {
                    editor.active = Some(active);
                    editor.active_error = None;
                }
                self.picker.begin(services);
                "Đã cập nhật trạng thái."
            }
            Written::NotSent(error) => {
                self.write_error(error);
                "Chưa gửi thao tác ghi. Nội dung đang sửa vẫn còn."
            }
            Written::Unknown(error) => {
                self.write_error(error);
                "UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi."
            }
            Written::Fenced => "Có thao tác đang chờ đối soát. Thao tác ghi đang bị khóa.",
            Written::Unavailable => "Không đặt được bản ghi chờ. Chưa gửi thao tác ghi.",
        });
    }

    fn write_error(&mut self, error: Option<RequestFailure>) {
        if let Some(error) = error {
            if let Some(editor) = &mut self.editor {
                let fields = error.catalog_fields();
                editor.errors = [
                    (CatalogField::Code, fields.code),
                    (CatalogField::Name, fields.name),
                    (CatalogField::Address, fields.address),
                    (CatalogField::Phone, fields.phone),
                    (CatalogField::TaxCode, fields.tax_code),
                ]
                .into_iter()
                .filter_map(|(field, value)| value.map(|error| (field, host_error(error))))
                .collect();
                editor.active_error = fields.is_active.map(host_error);
            }
            if error.error == ClientError::Forbidden {
                self.permitted_to_edit = false;
                if let Some(grants) = &mut self.picker.permissions {
                    grants.write = false;
                }
            }
        }
    }
}

fn show_editor(
    ui: &mut Ui,
    id: Id,
    editor: &mut Editor,
    enabled: bool,
    writable: bool,
    can_close: bool,
    controls: &mut Vec<Id>,
) -> (Option<Mutation>, bool) {
    ui.separator();
    ui.strong(match (&editor.form, editor.key.is_some()) {
        (Form::Warehouse(_), false) => "Kho mới",
        (Form::Warehouse(_), true) => "Chi tiết kho",
        (Form::Customer(_), false) => "Khách hàng mới",
        (Form::Customer(_), true) => "Chi tiết khách hàng",
    });
    if editor.requires_review {
        ui.label("Hủy sửa và chọn lại mục để đối chiếu dữ liệu hiện hành trước khi ghi tiếp.");
    }
    let mut field = |field: CatalogField, label: &str, value: Input<'_>| {
        let reply = match value {
            Input::Required(value) => editor_field(ui, id.with(label), label, value, enabled),
            Input::Optional(value) => {
                let mut text = value.clone().unwrap_or_default();
                let reply = editor_field(ui, id.with(label), label, &mut text, enabled);
                if reply.changed() {
                    *value = (!text.is_empty()).then_some(text);
                }
                reply
            }
        };
        controls.push(reply.id);
        if reply.changed() {
            editor.errors.retain(|(changed, _)| *changed != field);
        }
        for (_, error) in editor
            .errors
            .iter()
            .filter(|(changed, _)| *changed == field)
        {
            ui.label(*error);
        }
    };
    match &mut editor.form {
        Form::Warehouse(warehouse) => {
            field(
                CatalogField::Code,
                "Mã kho",
                Input::Required(&mut warehouse.code),
            );
            field(
                CatalogField::Name,
                "Tên kho",
                Input::Required(&mut warehouse.name),
            );
            field(
                CatalogField::Address,
                "Địa chỉ",
                Input::Optional(&mut warehouse.address),
            );
        }
        Form::Customer(customer) => {
            field(
                CatalogField::Code,
                "Mã khách hàng",
                Input::Required(&mut customer.code),
            );
            field(
                CatalogField::Name,
                "Tên khách hàng",
                Input::Required(&mut customer.name),
            );
            field(
                CatalogField::Address,
                "Địa chỉ",
                Input::Optional(&mut customer.address),
            );
            field(
                CatalogField::Phone,
                "Điện thoại",
                Input::Optional(&mut customer.phone),
            );
            field(
                CatalogField::TaxCode,
                "Mã số thuế",
                Input::Optional(&mut customer.tax_code),
            );
        }
    }

    ui.horizontal_wrapped(|ui| {
        let dirty = editor.dirty();
        let mut mutation = None;
        let save = ui.add_enabled(writable && dirty, Button::new("Lưu thay đổi"));
        controls.push(save.id);
        if save.clicked() {
            editor.errors = editor
                .form
                .errors()
                .into_iter()
                .map(|(field, error)| (field, input_error(error)))
                .collect();
            if editor.errors.is_empty() {
                mutation = Some(editor.form.save(editor.key));
            }
        }
        if let (Some(key), Some(active)) = (editor.key, editor.active) {
            let action = ui.add_enabled(
                writable && !dirty,
                Button::new(if active {
                    "Ngừng hoạt động"
                } else {
                    "Kích hoạt"
                }),
            );
            controls.push(action.id);
            if action.clicked() {
                mutation = Some(Mutation::active(key, !active));
            }
            if let Some(error) = editor.active_error {
                ui.label(error);
            }
        }
        let close = ui.add_enabled(
            can_close,
            Button::new(if dirty {
                "Hủy sửa"
            } else {
                "Đóng chi tiết"
            }),
        );
        controls.push(close.id);
        (mutation, close.clicked())
    })
    .inner
}

enum Input<'a> {
    Required(&'a mut String),
    Optional(&'a mut Option<String>),
}

fn read_error(error: ClientError) -> &'static str {
    match error {
        ClientError::Forbidden => "Máy chủ từ chối quyền danh mục.",
        ClientError::AuthenticationRequired | ClientError::SessionChanged => {
            "Cần đăng nhập lại để truy cập danh mục."
        }
        ClientError::Network => "Không kết nối được máy chủ danh mục.",
        ClientError::Http(404) => "Máy chủ không cung cấp chức năng này.",
        _ => "Không tải được dữ liệu danh mục.",
    }
}

fn input_error(error: CatalogInputError) -> &'static str {
    match error {
        CatalogInputError::Required => "Cần nhập trường này.",
        CatalogInputError::MaximumLength => "Trường này vượt quá độ dài cho phép.",
        CatalogInputError::InvalidCharacter => "Trường này chứa ký tự không hợp lệ.",
    }
}

fn host_error(error: CatalogFieldError) -> &'static str {
    match error {
        CatalogFieldError::Required => "Máy chủ yêu cầu nhập trường này.",
        CatalogFieldError::MaximumLength => "Máy chủ báo trường này quá dài.",
        CatalogFieldError::InvalidCharacter | CatalogFieldError::InvalidValue => {
            "Máy chủ báo giá trị không hợp lệ."
        }
        CatalogFieldError::Duplicate => "Giá trị này đã tồn tại.",
    }
}

#[cfg(test)]
mod tests;
