use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use api_client::{
    dto::{Product, ProductSaveRequest},
    products::{
        self, FrozenProductMutation, ProductFieldError, ProductLookup, ProductMutation,
        ProductMutationAck, ProductPage, ProductPermissions,
    },
    transport::{ClientError, RequestFailure},
};
use client_core::{
    products::{
        ProductField, ProductForm, ProductInputError, ProductPageQuery, ProductQueries,
        ProductQueryTicket, ProductViewKey,
    },
    workspace::{Context as WorkspaceContext, TabId},
};
use egui::{Button, Id, Response, Sense, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};
use tokio::{runtime::Handle, sync::oneshot};

use crate::{
    network_admission::NetworkAdmission,
    recovery::{DispatchResult, WriteGate},
    recovery_ui::CurrentApi,
};

const MAX_READS: usize = 2;
const LOOKUP_LIMIT: i32 = 50;
const BUSY: &str = "Ứng dụng đang bận. Vui lòng thử lại.";

#[derive(Clone)]
pub(crate) struct ProductWriteAccess {
    pub(crate) gate: WriteGate,
    pub(crate) revision: Arc<AtomicU64>,
    pub(crate) open: bool,
}

impl ProductWriteAccess {
    fn changed(&self, context: &egui::Context) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        context.request_repaint();
    }
}

pub(crate) struct ProductExecutor {
    pub(crate) workspace: WorkspaceContext,
    pub(crate) api: CurrentApi,
    pub(crate) writes: Option<ProductWriteAccess>,
    pub(crate) runtime: Handle,
    pub(crate) context: egui::Context,
    pub(crate) admission: NetworkAdmission,
}

impl ProductExecutor {
    pub(crate) fn for_tab(&self, tab: TabId) -> ProductServices<'_> {
        ProductServices {
            view: ProductViewKey {
                workspace: self.workspace.clone(),
                tab,
                auth_generation: self.api.generation,
            },
            fence_clear: self.writes.as_ref().is_some_and(|access| access.open),
            port: self,
        }
    }
}

impl ProductPort for ProductExecutor {
    fn submit(&self, request: Request) -> bool {
        let Some(slot) = self.admission.try_admit() else {
            return false;
        };
        let api = self.api.clone();
        let writes = self.writes.clone();
        let context = self.context.clone();
        self.runtime.spawn(async move {
            match request {
                Request::Permissions(reply) => {
                    let _ = reply
                        .send(products::permissions(&api.client, api.generation, &api.scope).await);
                }
                Request::Read(query, reply) => {
                    let read = match query {
                        Query::Page(query) => products::list(
                            &api.client,
                            api.generation,
                            &api.scope,
                            search(&query.search),
                            query.page_number,
                            query.page_size,
                            query.include_inactive,
                        )
                        .await
                        .map(ReadResult::Page),
                        Query::Lookup(text) => products::lookup(
                            &api.client,
                            api.generation,
                            &api.scope,
                            search(&text),
                            LOOKUP_LIMIT,
                        )
                        .await
                        .map(ReadResult::Lookup),
                    };
                    let _ = reply.send(read);
                }
                Request::Write(mutation, reply) => {
                    let _ = reply.send(write(&api, writes.as_ref(), &context, mutation).await);
                }
            }
            drop(slot);
            context.request_repaint();
        });
        true
    }
}

async fn write(
    api: &CurrentApi,
    writes: Option<&ProductWriteAccess>,
    context: &egui::Context,
    mutation: ProductMutation,
) -> WriteResult {
    let Some(writes) = writes.filter(|access| access.open) else {
        return WriteResult::Fenced;
    };
    let active = match &mutation {
        ProductMutation::SetActive { id, is_active } => Some((*id, *is_active)),
        _ => None,
    };
    let Ok((frozen, prepared)) = FrozenProductMutation::new(api.scope.clone(), mutation) else {
        return WriteResult::NotSent(None);
    };
    let result = writes
        .gate
        .execute(prepared, async |permit| {
            writes.changed(context);
            frozen
                .dispatch(permit, &api.client, api.generation)
                .await
                .into()
        })
        .await;
    writes.changed(context);
    match result {
        DispatchResult::Acknowledged(ProductMutationAck::Saved(product)) => {
            WriteResult::Saved(product)
        }
        DispatchResult::Acknowledged(ProductMutationAck::ActiveChanged) => match active {
            Some((id, value)) => WriteResult::ActiveChanged(id, value),
            None => WriteResult::Unknown(None),
        },
        DispatchResult::NotSent(error) => WriteResult::NotSent(error),
        DispatchResult::Uncertain { error, .. } => WriteResult::Unknown(error),
        DispatchResult::Fenced => WriteResult::Fenced,
        DispatchResult::Unavailable => WriteResult::Unavailable,
    }
}

fn search(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

trait ProductPort {
    fn submit(&self, request: Request) -> bool;
}

pub(crate) struct ProductServices<'a> {
    view: ProductViewKey,
    fence_clear: bool,
    port: &'a dyn ProductPort,
}

enum Request {
    Permissions(oneshot::Sender<Result<ProductPermissions, RequestFailure>>),
    Read(Query, oneshot::Sender<Result<ReadResult, RequestFailure>>),
    Write(ProductMutation, oneshot::Sender<WriteResult>),
}

enum Query {
    Page(ProductPageQuery),
    Lookup(String),
}

enum ReadResult {
    Page(ProductPage),
    Lookup(Vec<ProductLookup>),
}

enum WriteResult {
    Saved(Product),
    ActiveChanged(i32, bool),
    NotSent(Option<RequestFailure>),
    Unknown(Option<RequestFailure>),
    Fenced,
    Unavailable,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Page,
    Lookup,
}

struct ReadJob {
    ticket: ProductQueryTicket,
    reply: oneshot::Receiver<Result<ReadResult, RequestFailure>>,
}

struct WriteJob {
    view: ProductViewKey,
    reply: oneshot::Receiver<WriteResult>,
}

#[derive(Default)]
pub(crate) struct ProductUi {
    mode: Mode,
    query: ProductPageQuery,
    page: Option<ProductPage>,
    lookup: Option<Vec<ProductLookup>>,
    view: Option<ProductViewKey>,
    workspace_owner: Option<WorkspaceContext>,
    queries: ProductQueries,
    reads: Vec<ReadJob>,
    permissions: Option<ProductPermissions>,
    checking: Option<oneshot::Receiver<Result<ProductPermissions, RequestFailure>>>,
    open_to_editing: bool,
    writing: Option<WriteJob>,
    editor: Option<Editor>,
    editor_generation: u64,
    close_blocked: bool,
    read_status: Option<&'static str>,
    write_status: Option<&'static str>,
    controls: Vec<Id>,
    last_focus: Option<Id>,
}

#[derive(Default)]
struct Editor {
    target: Option<i32>,
    active: Option<bool>,
    original: ProductForm,
    form: ProductForm,
    field_errors: Vec<(ProductField, &'static str)>,
    active_error: Option<&'static str>,
    requires_review: bool,
}

impl Editor {
    fn from_product(product: &Product) -> Self {
        let form = ProductForm {
            code: product.code.clone(),
            name: product.name.clone(),
            unit: product.unit.clone(),
        };
        Self {
            target: Some(product.id.get()),
            active: Some(product.is_active),
            original: form.clone(),
            form,
            ..Self::default()
        }
    }

    fn dirty(&self) -> bool {
        self.form != self.original
    }

    fn apply_field_errors(&mut self, error: RequestFailure) {
        let fields = error.product_fields();
        self.field_errors = [
            (ProductField::Code, fields.code),
            (ProductField::Name, fields.name),
            (ProductField::Unit, fields.unit),
        ]
        .into_iter()
        .filter_map(|(field, error)| error.map(|error| (field, host_field_error(error))))
        .collect();
        self.active_error = fields.is_active.map(host_field_error);
    }
}

impl ProductUi {
    pub(crate) fn has_unsaved_changes(&self) -> bool {
        self.editor.as_ref().is_some_and(Editor::dirty)
    }

    pub(crate) fn request_close(&mut self) -> bool {
        self.close_blocked = self.has_unsaved_changes();
        !self.close_blocked
    }

    fn open_editor(&mut self, editor: Editor) {
        self.editor_generation += 1;
        self.editor = Some(editor);
        self.close_blocked = false;
    }

    fn hide_catalog(&mut self) {
        self.queries.invalidate();
        self.page = None;
        self.lookup = None;
        if !self.has_unsaved_changes() {
            self.editor = None;
        }
    }

    pub(crate) fn owns_focus(&self, id: Id) -> bool {
        self.controls.contains(&id)
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        restore_focus: bool,
        services: Option<&ProductServices<'_>>,
    ) -> Id {
        self.update(services);
        self.controls.clear();
        let online = services.is_some();
        let can_read = online && self.permissions.as_ref().is_some_and(|grants| grants.read);
        let can_write = self.writing.is_none()
            && self.permissions.as_ref().is_some_and(|grants| grants.write)
            && services.is_some_and(|services| services.fence_clear);
        let mut query_now = false;
        let old_mode = self.mode;
        ui.horizontal(|ui| {
            self.controls.push(
                ui.selectable_value(&mut self.mode, Mode::Page, "Danh sách sản phẩm")
                    .id,
            );
            self.controls.push(
                ui.selectable_value(&mut self.mode, Mode::Lookup, "Tra cứu nhanh")
                    .id,
            );
        });
        if old_mode != self.mode {
            self.change_filter();
            query_now = true;
        }

        let search_box = ui
            .horizontal_wrapped(|ui| {
                let search_box = ui
                    .add(
                        TextEdit::singleline(&mut self.query.search)
                            .id(id.with("product-search"))
                            .desired_width(180.0)
                            .hint_text("Mã hoặc tên sản phẩm"),
                    )
                    .accessible_name("Tìm sản phẩm");
                self.controls.push(search_box.id);
                if search_box.changed() {
                    self.change_filter();
                }
                let search_button = ui.add_enabled(
                    can_read && self.reads.len() < MAX_READS,
                    Button::new("Tìm kiếm"),
                );
                self.controls.push(search_button.id);
                query_now |= search_button.clicked();
                if self.mode == Mode::Page {
                    let inactive = ui.checkbox(
                        &mut self.query.include_inactive,
                        "Gồm sản phẩm ngừng hoạt động",
                    );
                    self.controls.push(inactive.id);
                    if inactive.changed() {
                        self.change_filter();
                        query_now = true;
                    }
                }
                search_box
            })
            .inner;

        if let Some(services) = services {
            if self.permissions.is_none()
                && self.checking.is_none()
                && ui.button("Kiểm tra lại quyền sản phẩm").clicked()
            {
                self.check_permissions(services);
            }
            if query_now && can_read {
                self.begin_read(services);
            }
        }
        if !online {
            ui.add(
                egui::Label::new(if self.editor.is_some() {
                    "Mất kết nối hoặc cần đăng nhập lại. Nội dung đang sửa vẫn còn."
                } else {
                    "Đăng nhập để xem sản phẩm."
                })
                .sense(Sense::focusable_noninteractive()),
            );
        } else if self.checking.is_some() {
            ui.label("Đang kiểm tra quyền sản phẩm…");
        } else if let Some(grants) = &self.permissions {
            if !grants.read {
                ui.label("Tài khoản hiện tại không có quyền xem sản phẩm.");
            } else if !grants.write {
                ui.label("Tài khoản hiện tại có quyền xem.");
            } else if !can_write && self.writing.is_none() {
                ui.label("Thao tác ghi đang bị khóa. Kiểm tra mục đối soát.");
            }
        }
        if self.reads.iter().any(|read| {
            self.view
                .as_ref()
                .is_some_and(|view| self.queries.accepts(&read.ticket, view))
        }) {
            ui.label("Đang tải sản phẩm…");
        }
        if let Some(status) = self.read_status {
            ui.label(status);
        }

        if self.mode == Mode::Page {
            let paging = self.draw_paging(ui, can_read && self.reads.len() < MAX_READS);
            if paging != 0
                && let Some(services) = services
            {
                let previous = self.query.page_number;
                self.query.page_number += paging;
                if !self.begin_read(services) {
                    self.query.page_number = previous;
                }
            }
            let can_choose =
                self.writing.is_none() && !self.editor.as_ref().is_some_and(Editor::dirty);
            let new = ui.add_enabled(can_write && can_choose, Button::new("Tạo sản phẩm"));
            self.controls.push(new.id);
            if new.clicked() {
                self.open_editor(Editor::default());
                self.write_status = None;
            }
            if can_read {
                self.draw_page(ui, id, can_choose);
            }
            let can_edit = self.open_to_editing && self.writing.is_none();
            let can_edit_existing = self
                .editor
                .as_ref()
                .is_none_or(|editor| editor.target.is_none() || can_read);
            if let Some(mutation) =
                self.draw_editor(ui, id, can_edit, can_write && can_edit_existing)
                && let Some(services) = services
            {
                self.begin_write(services, mutation);
            }
        } else if can_read {
            self.draw_lookup(ui, id);
        }

        if self.close_blocked && self.has_unsaved_changes() {
            ui.label("Lưu hoặc hủy thay đổi sản phẩm trước khi đóng tab.");
        }
        if self.writing.is_some() {
            ui.label("Đang ghi sản phẩm…");
        }
        if let Some(status) = self.write_status {
            ui.label(status);
        }

        if restore_focus {
            let target = self
                .last_focus
                .filter(|focused| self.controls.contains(focused))
                .unwrap_or(search_box.id);
            ui.memory_mut(|memory| memory.request_focus(target));
        }
        if let Some(focused) = ui.memory(|memory| memory.focused())
            && self.controls.contains(&focused)
        {
            self.last_focus = Some(focused);
        }
        search_box.id
    }

    fn check_permissions(&mut self, services: &ProductServices<'_>) {
        let (send, reply) = oneshot::channel();
        if services.port.submit(Request::Permissions(send)) {
            self.checking = Some(reply);
            self.read_status = None;
        } else {
            self.read_status = Some(BUSY);
        }
    }

    fn update(&mut self, services: Option<&ProductServices<'_>>) {
        let view = services.map(|services| &services.view);
        if self.view.as_ref() != view {
            if let Some(current) = view {
                if self
                    .workspace_owner
                    .as_ref()
                    .is_some_and(|owner| owner != &current.workspace)
                {
                    *self = Self {
                        editor_generation: self.editor_generation,
                        ..Self::default()
                    };
                }
                self.workspace_owner = Some(current.workspace.clone());
            }
            self.view = view.cloned();
            self.hide_catalog();
            self.reads.clear();
            self.permissions = None;
            self.checking = None;
            self.read_status = None;
            if let Some(services) = services {
                self.check_permissions(services);
            }
        }

        if let Some(received) = receive(&mut self.checking) {
            match received {
                Some(Ok(grants)) => {
                    self.open_to_editing = grants.write;
                    if !grants.read {
                        self.hide_catalog();
                    }
                    self.permissions = Some(grants);
                    if let Some(services) = services {
                        self.begin_read(services);
                    }
                }
                Some(Err(error)) => {
                    self.read_status = Some(request_status(error.error));
                }
                None => self.read_status = Some("Không kiểm tra được quyền sản phẩm."),
            }
        }

        let queries = &self.queries;
        let mut ready = None;
        self.reads.retain_mut(|read| {
            let received = match read.reply.try_recv() {
                Ok(result) => Some(result),
                Err(oneshot::error::TryRecvError::Empty) => return true,
                Err(oneshot::error::TryRecvError::Closed) => None,
            };
            if view.is_some_and(|view| queries.accepts(&read.ticket, view)) {
                ready = Some(received);
            }
            false
        });
        if let Some(ready) = ready {
            match ready {
                Some(Ok(ReadResult::Page(page))) => self.page = Some(page),
                Some(Ok(ReadResult::Lookup(items))) => self.lookup = Some(items),
                Some(Err(error)) => {
                    if error.error == ClientError::Forbidden {
                        self.permissions = None;
                        self.hide_catalog();
                    }
                    self.read_status = Some(request_status(error.error));
                }
                None => self.read_status = Some("Không nhận được dữ liệu sản phẩm."),
            }
        }

        if let Some(writing) = &mut self.writing {
            let received = match writing.reply.try_recv() {
                Ok(result) => result,
                Err(oneshot::error::TryRecvError::Empty) => return,
                Err(oneshot::error::TryRecvError::Closed) => WriteResult::Unknown(None),
            };
            let current = view == Some(&writing.view);
            self.writing = None;
            if current {
                self.finish_write(received, services.expect("current request has a session"));
            } else {
                if matches!(
                    received,
                    WriteResult::Saved(_)
                        | WriteResult::ActiveChanged(..)
                        | WriteResult::Unknown(_)
                ) && let Some(editor) = self.editor.as_mut()
                {
                    editor.requires_review = true;
                }
                self.write_status =
                    Some("Phiên đã thay đổi. Kiểm tra trạng thái ghi trong mục đối soát.");
            }
        }
    }

    fn change_filter(&mut self) {
        self.query.page_number = 1;
        self.queries.invalidate();
        self.page = None;
        self.lookup = None;
        self.read_status = None;
    }

    fn begin_read(&mut self, services: &ProductServices<'_>) -> bool {
        if !self.permissions.as_ref().is_some_and(|grants| grants.read) {
            return false;
        }
        if self.reads.len() >= MAX_READS {
            self.read_status = Some(BUSY);
            return false;
        }
        if !self.query.is_valid() {
            self.read_status = Some("Kiểm tra từ khóa tìm kiếm.");
            return false;
        }
        let query = match self.mode {
            Mode::Page => Query::Page(self.query.clone()),
            Mode::Lookup => Query::Lookup(self.query.search.clone()),
        };
        let (send, reply) = oneshot::channel();
        if !services.port.submit(Request::Read(query, send)) {
            self.read_status = Some(BUSY);
            return false;
        }
        self.read_status = None;
        self.reads.push(ReadJob {
            ticket: self.queries.begin(services.view.clone()),
            reply,
        });
        true
    }

    fn begin_write(&mut self, services: &ProductServices<'_>, mutation: ProductMutation) {
        if self.writing.is_some() || !services.fence_clear {
            return;
        }
        let (send, reply) = oneshot::channel();
        if !services.port.submit(Request::Write(mutation, send)) {
            self.write_status = Some("Ứng dụng đang bận. Chưa gửi thao tác ghi.");
            return;
        }
        self.write_status = None;
        self.writing = Some(WriteJob {
            view: services.view.clone(),
            reply,
        });
    }

    fn finish_write(&mut self, result: WriteResult, services: &ProductServices<'_>) {
        let mut refresh = false;
        let mut failure = None;
        self.write_status = Some(match result {
            WriteResult::Saved(product) => {
                self.open_editor(Editor::from_product(&product));
                refresh = true;
                "Đã lưu sản phẩm."
            }
            WriteResult::ActiveChanged(id, value) => {
                if let Some(editor) = self
                    .editor
                    .as_mut()
                    .filter(|editor| editor.target == Some(id))
                {
                    editor.active = Some(value);
                    editor.active_error = None;
                }
                refresh = true;
                "Đã cập nhật trạng thái sản phẩm."
            }
            WriteResult::NotSent(error) => {
                failure = error;
                "Chưa gửi thao tác ghi. Nội dung đang sửa vẫn còn."
            }
            WriteResult::Unknown(error) => {
                failure = error;
                "UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi."
            }
            WriteResult::Fenced => "Có thao tác đang chờ đối soát. Thao tác ghi đang bị khóa.",
            WriteResult::Unavailable => "Không đặt được bản ghi chờ. Chưa gửi thao tác ghi.",
        });
        if let Some(error) = failure {
            if let Some(editor) = self.editor.as_mut() {
                editor.apply_field_errors(error);
            }
            if error.error == ClientError::Forbidden {
                if let Some(grants) = self.permissions.as_mut() {
                    grants.write = false;
                }
                self.open_to_editing = false;
                self.check_permissions(services);
            }
        }
        if refresh {
            self.begin_read(services);
        }
    }

    fn draw_paging(&mut self, ui: &mut Ui, can_read: bool) -> i32 {
        let page = self.page.as_ref();
        let shown = page.map_or(self.query.page_number, |page| page.page_number);
        let can_next = page.is_some_and(|page| {
            i64::from(page.page_number) * i64::from(page.page_size) < page.total_count
        }) && self.query.page_number < i32::MAX;
        ui.horizontal(|ui| {
            let previous = ui.add_enabled(
                can_read && self.query.page_number > 1,
                Button::new("Trang trước"),
            );
            let next = ui.add_enabled(can_read && can_next, Button::new("Trang sau"));
            self.controls.extend([previous.id, next.id]);
            ui.label(format!("Trang {shown}"));
            if let Some(page) = page {
                ui.label(format!("{} sản phẩm", page.total_count));
            }
            i32::from(next.clicked()) - i32::from(previous.clicked())
        })
        .inner
    }

    fn draw_page(&mut self, ui: &mut Ui, id: Id, can_choose: bool) {
        let Some(page) = &self.page else {
            return;
        };
        if page.items.is_empty() {
            ui.label("Không tìm thấy sản phẩm.");
            return;
        }
        let mut selected = None;
        let previous = self.editor.as_ref().and_then(|editor| editor.target);
        table(
            ui,
            id.with("product-page"),
            &["Mã", "Tên sản phẩm", "Đơn vị", "Trạng thái"],
        )
        .body(|body| {
            body.rows(25.0, page.items.len(), |mut row| {
                let item = &page.items[row.index()];
                row.col(|ui| {
                    let product_id = item.id.get();
                    let item_button = ui
                        .push_id(product_id, |ui| {
                            ui.add_enabled(
                                can_choose,
                                Button::selectable(previous == Some(product_id), &item.code),
                            )
                            .accessible_name(format!("Chọn sản phẩm {}", item.code))
                        })
                        .inner;
                    self.controls.push(item_button.id);
                    if item_button.clicked() {
                        selected = Some(item);
                    }
                });
                row.col(|ui| {
                    ui.label(&item.name);
                });
                row.col(|ui| {
                    ui.label(&item.unit);
                });
                row.col(|ui| {
                    ui.label(active_label(item.is_active));
                });
            });
        });
        if let Some(item) = selected {
            self.open_editor(Editor::from_product(item));
            self.write_status = None;
        }
    }

    fn draw_lookup(&self, ui: &mut Ui, id: Id) {
        let Some(lookup) = &self.lookup else {
            return;
        };
        if lookup.is_empty() {
            ui.label("Không tìm thấy sản phẩm.");
            return;
        }
        table(
            ui,
            id.with("product-lookup"),
            &["Mã", "Tên sản phẩm", "Trạng thái"],
        )
        .body(|body| {
            body.rows(25.0, lookup.len(), |mut row| {
                let item = &lookup[row.index()];
                row.col(|ui| {
                    ui.label(&item.code);
                });
                row.col(|ui| {
                    ui.label(&item.name);
                });
                row.col(|ui| {
                    ui.label(active_label(item.is_active));
                });
            });
        });
    }

    fn draw_editor(
        &mut self,
        ui: &mut Ui,
        id: Id,
        can_edit: bool,
        can_write: bool,
    ) -> Option<ProductMutation> {
        let id = id.with(("product-editor", self.editor_generation));
        let editor = self.editor.as_mut()?;
        let can_write = can_write && !editor.requires_review;
        if editor.requires_review {
            ui.label(
                "Hủy sửa và chọn lại sản phẩm để đối chiếu dữ liệu hiện hành trước khi ghi tiếp.",
            );
        }
        ui.separator();
        ui.strong(if editor.target.is_some() {
            "Chi tiết sản phẩm"
        } else {
            "Sản phẩm mới"
        });
        ui.vertical(|ui| {
            for (field, label, text) in [
                (ProductField::Code, "Mã sản phẩm", &mut editor.form.code),
                (ProductField::Name, "Tên sản phẩm", &mut editor.form.name),
                (ProductField::Unit, "Đơn vị", &mut editor.form.unit),
            ] {
                let response = editor_field(ui, id.with(label), label, text, can_edit);
                self.controls.push(response.id);
                if response.changed() {
                    editor
                        .field_errors
                        .retain(|(error_field, _)| *error_field != field);
                }
                for (_, error) in editor
                    .field_errors
                    .iter()
                    .filter(|(error_field, _)| *error_field == field)
                {
                    ui.label(*error);
                }
            }
        });
        let mut mutation = None;
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            let dirty = editor.dirty();
            let save = ui.add_enabled(can_write && dirty, Button::new("Lưu sản phẩm"));
            self.controls.push(save.id);
            if save.clicked() {
                editor.field_errors = editor
                    .form
                    .errors()
                    .into_iter()
                    .map(|(field, error)| (field, local_field_error(error)))
                    .collect();
                if editor.field_errors.is_empty() {
                    let body = ProductSaveRequest {
                        code: editor.form.code.clone(),
                        name: editor.form.name.clone(),
                        unit: editor.form.unit.clone(),
                    };
                    mutation = Some(match editor.target {
                        Some(id) => ProductMutation::Update { id, body },
                        None => ProductMutation::Create(body),
                    });
                }
            }
            if let (Some(product_id), Some(active)) = (editor.target, editor.active) {
                let active = ui
                    .add_enabled(
                        can_write && !dirty,
                        Button::new(if active {
                            "Ngừng hoạt động"
                        } else {
                            "Kích hoạt sản phẩm"
                        }),
                    )
                    .on_hover_text("Thay đổi trạng thái sản phẩm");
                self.controls.push(active.id);
                if active.clicked()
                    && let Some(current) = editor.active
                {
                    mutation = Some(ProductMutation::SetActive {
                        id: product_id,
                        is_active: !current,
                    });
                }
                if let Some(error) = editor.active_error {
                    ui.label(error);
                }
            }
            let cancel = ui.add_enabled(
                self.writing.is_none(),
                Button::new(if dirty {
                    "Hủy sửa sản phẩm"
                } else {
                    "Đóng chi tiết sản phẩm"
                }),
            );
            self.controls.push(cancel.id);
            close = cancel.clicked();
        });
        if close {
            self.editor = None;
        }
        mutation
    }
}

fn receive<T>(receiver: &mut Option<oneshot::Receiver<T>>) -> Option<Option<T>> {
    let result = match receiver.as_mut()?.try_recv() {
        Ok(result) => Some(result),
        Err(oneshot::error::TryRecvError::Empty) => return None,
        Err(oneshot::error::TryRecvError::Closed) => None,
    };
    *receiver = None;
    Some(result)
}

fn table<'a>(ui: &'a mut Ui, id: Id, headings: &[&str]) -> egui_extras::Table<'a> {
    let height = (ui.available_height() / 2.0).clamp(72.0, 220.0);
    TableBuilder::new(ui)
        .id_salt(id)
        .striped(true)
        .column(Column::initial(100.0).at_least(50.0).resizable(true))
        .column(Column::remainder().at_least(70.0))
        .columns(Column::auto().at_least(50.0), headings.len() - 2)
        .min_scrolled_height(0.0)
        .max_scroll_height(height)
        .header(25.0, |mut header| {
            for label in headings {
                header.col(|ui| {
                    ui.strong(*label);
                });
            }
        })
}

fn editor_field(
    ui: &mut Ui,
    id: Id,
    label: &str,
    text: &mut String,
    interactive: bool,
) -> Response {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        ui.add(
            TextEdit::singleline(text)
                .id(id)
                .interactive(interactive)
                .desired_width(240.0),
        )
        .accessible_name(label)
    })
    .inner
}

fn request_status(error: ClientError) -> &'static str {
    match error {
        ClientError::Forbidden => "Máy chủ từ chối quyền sản phẩm.",
        ClientError::AuthenticationRequired | ClientError::SessionChanged => {
            "Cần đăng nhập lại để truy cập sản phẩm."
        }
        ClientError::Network => "Không kết nối được máy chủ sản phẩm.",
        ClientError::Http(404) => "Máy chủ không cung cấp chức năng này.",
        _ => "Không tải được dữ liệu sản phẩm.",
    }
}

fn active_label(active: bool) -> &'static str {
    if active {
        "Đang hoạt động"
    } else {
        "Đã ngừng"
    }
}

fn local_field_error(error: ProductInputError) -> &'static str {
    match error {
        ProductInputError::Required => "Cần nhập trường này.",
        ProductInputError::MaximumLength => "Trường này vượt quá độ dài cho phép.",
        ProductInputError::InvalidCharacter => "Trường này chứa ký tự không hợp lệ.",
    }
}

fn host_field_error(error: ProductFieldError) -> &'static str {
    match error {
        ProductFieldError::Required => "Máy chủ yêu cầu nhập trường này.",
        ProductFieldError::MaximumLength => "Máy chủ báo trường này quá dài.",
        ProductFieldError::InvalidCharacter | ProductFieldError::InvalidValue => {
            "Máy chủ báo giá trị không hợp lệ."
        }
        ProductFieldError::Duplicate => "Giá trị này đã tồn tại.",
    }
}

#[cfg(test)]
#[path = "products_ui_tests.rs"]
mod tests;
