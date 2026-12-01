use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use api_client::{
    auth::{Phase, ProtectedRequest, SessionClient},
    catalog::{Customer, Warehouse, customers, warehouses},
    dto::{Product, ReceiptDetail},
    products, receipt,
    web4::{self, OriginalOutcome, RecoveryResult, UnknownReason},
    web5::{self, TerminalEvidence},
};
use client_core::{
    drafts::{DraftBody, Scope, StoredDraft},
    recovery::{AuthorizedBaseline, Fence, OperationKind, PendingWrite, RecoveryProtocol},
};
use egui::{Context, Ui};
use serde_json::Value;
use tokio::{runtime::Handle, sync::oneshot};

use crate::{
    network_admission::CatalogWriteAccess,
    receipt_workflow::ReceiptWorkflow,
    recovery::WriteGate,
    sales_workflow::{SalesTerminalConfirmation, SalesWorkflow},
    storage::pending::ReleaseResult,
};

#[derive(Clone)]
pub(crate) struct CurrentApi {
    pub(crate) client: SessionClient,
    pub(crate) generation: u64,
    pub(crate) scope: Scope,
}

impl CurrentApi {
    fn is_current(&self) -> bool {
        let view = self.client.view();
        view.generation == self.generation
            && view.scope.as_ref() == Some(&self.scope)
            && view.phase == Phase::Active
    }

    async fn object(&self, route: &str) -> Option<Value> {
        self.client
            .send_scoped(self.generation, &self.scope, ProtectedRequest::get(route))
            .await
            .ok()
    }

    async fn list(&self, route: &str) -> Option<Vec<Value>> {
        self.client
            .send_scoped_list::<Value>(self.generation, &self.scope, ProtectedRequest::get(route))
            .await
            .ok()
    }
}

enum Event {
    Inspected(Result<Fence, crate::recovery::StoreUnavailable>),
    Progress {
        message: String,
        evidence: Option<ReviewEvidence>,
        released: bool,
        document: Option<String>,
        draft_update: Option<Box<StoredDraft>>,
    },
}

enum ReviewEvidence {
    Certificate(TerminalEvidence),
    Baseline(TerminalEvidence, Value),
}

#[derive(Clone, Default)]
struct DocumentRecovery {
    receipts: Option<ReceiptWorkflow>,
    sales: Option<SalesWorkflow>,
}

impl DocumentRecovery {
    fn supports(&self, record: &PendingWrite) -> bool {
        if record.draft_id().is_none() {
            return true;
        }
        if is_receipt(record) {
            self.receipts.is_some()
        } else {
            self.sales.is_some()
        }
    }
}

fn is_receipt(record: &PendingWrite) -> bool {
    matches!(
        record.journal_kind(),
        Some(
            OperationKind::ReceiptCreate
                | OperationKind::ReceiptUpdate
                | OperationKind::ReceiptPost
        )
    )
}

pub(crate) struct RecoveryUi {
    gate: WriteGate,
    runtime: Handle,
    context: Context,
    scope: Option<Scope>,
    generation: Option<u64>,
    initialized: bool,
    visible: bool,
    fence: Option<Fence>,
    fault: bool,
    message: String,
    document: Option<String>,
    evidence: Option<ReviewEvidence>,
    pending: Option<oneshot::Receiver<Event>>,
    api: Option<CurrentApi>,
    workflows: DocumentRecovery,
    draft_update: Option<Box<StoredDraft>>,
    write_revision: Arc<AtomicU64>,
    observed_write_revision: u64,
}

impl RecoveryUi {
    pub(crate) fn new(gate: WriteGate, runtime: Handle, context: Context) -> Self {
        Self {
            gate,
            runtime,
            context,
            scope: None,
            generation: None,
            initialized: false,
            visible: false,
            fence: None,
            fault: false,
            message: String::new(),
            document: None,
            evidence: None,
            pending: None,
            api: None,
            workflows: DocumentRecovery::default(),
            draft_update: None,
            write_revision: Arc::new(AtomicU64::new(0)),
            observed_write_revision: 0,
        }
    }

    pub(crate) fn set_receipts(&mut self, workflow: ReceiptWorkflow) {
        self.workflows.receipts = Some(workflow);
    }

    pub(crate) fn set_sales(&mut self, workflow: SalesWorkflow) {
        self.workflows.sales = Some(workflow);
    }

    pub(crate) fn take_receipt_update(&mut self) -> Option<StoredDraft> {
        if matches!(
            self.draft_update.as_ref()?.draft.body,
            DraftBody::Receipt(_)
        ) {
            self.draft_update.take().map(|stored| *stored)
        } else {
            None
        }
    }

    pub(crate) fn take_sales_update(&mut self) -> Option<StoredDraft> {
        if matches!(self.draft_update.as_ref()?.draft.body, DraftBody::Sales(_)) {
            self.draft_update.take().map(|stored| *stored)
        } else {
            None
        }
    }

    pub(crate) fn sync(&mut self, scope: Option<Scope>, api: Option<CurrentApi>) {
        let generation = api.as_ref().map(|api| api.generation);
        let changed = !self.initialized || self.scope != scope || self.generation != generation;
        self.api = api;
        if changed {
            self.initialized = true;
            self.scope = scope;
            self.generation = generation;
            self.fence = None;
            self.fault = false;
            self.message.clear();
            self.document = None;
            self.evidence = None;
            self.draft_update = None;
            self.pending = None;
            self.observed_write_revision = self.write_revision.load(Ordering::Acquire);
            self.inspect();
        }
        self.poll();
        let revision = self.write_revision.load(Ordering::Acquire);
        if self.pending.is_none() && self.observed_write_revision != revision {
            self.observed_write_revision = revision;
            self.inspect();
        }
    }

    pub(crate) fn catalog_write_access(&self) -> CatalogWriteAccess {
        CatalogWriteAccess {
            gate: self.gate.clone(),
            revision: Arc::clone(&self.write_revision),
            open: self.pending.is_none()
                && !self.fault
                && matches!(self.fence, Some(Fence::Clear))
                && self.observed_write_revision == self.write_revision.load(Ordering::Acquire),
        }
    }

    fn start(&mut self, action: impl Future<Output = Event> + Send + 'static) {
        let (result, reply) = oneshot::channel();
        let context = self.context.clone();
        self.runtime.spawn(async move {
            let _ = result.send(action.await);
            context.request_repaint();
        });
        self.pending = Some(reply);
    }

    fn inspect(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let gate = self.gate.clone();
        let scope = self.scope.clone();
        self.start(async move { Event::Inspected(gate.inspect(scope).await) });
    }

    fn poll(&mut self) {
        let Some(reply) = &mut self.pending else {
            return;
        };
        let event = match reply.try_recv() {
            Ok(event) => event,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => {
                self.pending = None;
                self.fault = true;
                return;
            }
        };
        self.pending = None;
        match event {
            Event::Inspected(result) => {
                if let Ok(fence) = result {
                    if self.fence.as_ref() != Some(&fence) {
                        self.message.clear();
                        self.document = None;
                        self.evidence = None;
                    }
                    self.fault = false;
                    self.fence = Some(fence);
                } else {
                    self.fence = None;
                    self.fault = true;
                }
            }
            Event::Progress {
                message,
                evidence,
                released,
                document,
                draft_update,
            } => {
                self.message = message;
                self.evidence = evidence;
                self.document = document;
                self.draft_update = draft_update;
                if released {
                    self.fence = Some(Fence::Clear);
                }
            }
        }
    }

    pub(crate) fn toolbar(&mut self, ui: &mut Ui) {
        if ui
            .toggle_value(&mut self.visible, "Đối soát thao tác ghi")
            .changed()
            && self.visible
        {
            self.inspect();
        }
        if self.fault || matches!(self.fence, Some(Fence::OtherOwner | Fence::Owned(_))) {
            ui.label("Đang khóa ghi");
        }
    }

    pub(crate) fn show(&mut self, context: &Context) {
        if !self.visible {
            return;
        }
        let mut visible = self.visible;
        egui::Window::new("Đối soát thao tác ghi")
            .open(&mut visible)
            .show(context, |ui| {
                self.show_contents(ui);
            });
        self.visible = visible;
    }

    fn show_contents(&mut self, ui: &mut Ui) {
        let working = self.pending.is_some();
        if ui
            .add_enabled(!working, egui::Button::new("Tải lại trạng thái"))
            .clicked()
        {
            self.message.clear();
            self.document = None;
            self.evidence = None;
            self.inspect();
        }
        if self.fault {
            ui.label("Không đọc được bản ghi đối soát. Thao tác ghi vẫn bị khóa.");
        } else if let Some(fence) = &self.fence {
            match fence {
                Fence::Clear => {
                    ui.label("Không có thao tác đang chờ đối soát.");
                }
                Fence::OtherOwner => {
                    ui.label(
                        "Có thao tác đang chờ. Đăng nhập đúng tài khoản và máy chủ để kiểm tra.",
                    );
                }
                Fence::Owned(record) => {
                    let record = record.clone();
                    let status = if self.document.is_some() {
                        "COMMITTED"
                    } else if self.evidence.is_some() {
                        "NOT_EXECUTED"
                    } else {
                        "UNKNOWN"
                    };
                    ui.label(format!("{status} · {}", record.operation_id()));
                    ui.label(format!("{} {}", record.method(), record.route_scope()));
                    self.show_actions(ui, record, working);
                }
            }
        }
        if working {
            ui.spinner();
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        if let Some(document) = &self.document {
            show_data(ui, "Mở kết quả gốc", document);
        }
        if let Some(ReviewEvidence::Baseline(_, baseline)) = &self.evidence
            && let Ok(document) = serde_json::to_string_pretty(baseline)
        {
            show_data(ui, "Dữ liệu hiện hành trên máy chủ", &document);
        }
    }

    fn show_actions(&mut self, ui: &mut Ui, record: PendingWrite, working: bool) {
        let Some(api) = self.api.clone() else {
            ui.label("Cần một phiên hiện hành để kiểm tra máy chủ.");
            return;
        };
        let gate = self.gate.clone();
        let workflows = self.workflows.clone();
        if ui
            .add_enabled(!working, egui::Button::new("Kiểm tra kết quả trên máy chủ"))
            .clicked()
        {
            self.evidence = None;
            self.message.clear();
            self.start(async move { check(gate, workflows, api, record).await });
            return;
        }

        let action_label = match self.evidence {
            Some(ReviewEvidence::Certificate(_)) => "Tải dữ liệu hiện hành",
            Some(ReviewEvidence::Baseline(_, _)) if !workflows.supports(&record) => {
                ui.label("Cần cập nhật bản nháp từ dữ liệu này trước khi cho phép ghi tiếp.");
                return;
            }
            Some(ReviewEvidence::Baseline(_, _)) => "Xác nhận cho phép lập ý định mới",
            None => return,
        };
        if !ui
            .add_enabled(!working, egui::Button::new(action_label))
            .clicked()
        {
            return;
        }
        match self.evidence.take() {
            Some(ReviewEvidence::Certificate(terminal)) => {
                self.start(async move { load_baseline(api, record, terminal).await });
            }
            Some(ReviewEvidence::Baseline(terminal, baseline)) => {
                self.start(async move {
                    confirm(gate, workflows, api, record, terminal, baseline).await
                });
            }
            None => {}
        }
    }
}

fn progress(message: impl Into<String>, evidence: Option<ReviewEvidence>, released: bool) -> Event {
    Event::Progress {
        message: message.into(),
        evidence,
        released,
        document: None,
        draft_update: None,
    }
}

fn show_data(ui: &mut Ui, title: &'static str, data: &str) {
    egui::CollapsingHeader::new(title).show(ui, |ui| {
        egui::ScrollArea::vertical()
            .max_height(280.0)
            .show(ui, |ui| {
                ui.code(data);
            });
    });
}

async fn check(
    gate: WriteGate,
    workflows: DocumentRecovery,
    api: CurrentApi,
    record: PendingWrite,
) -> Event {
    let result = match record.protocol() {
        RecoveryProtocol::Web4 => web4::status(&api.client, api.generation, &record).await,
        RecoveryProtocol::Web5 => web5::resolve(&api.client, api.generation, &record).await,
        RecoveryProtocol::Readback => {
            let observed = readback(&api, &record).await;
            return progress(
                observed.map_or_else(
                    || "UNKNOWN · Chưa đọc được dữ liệu hiện hành. Khóa ghi được giữ.".to_owned(),
                    |data| format!("READBACK_OBSERVED · {data}\nUNKNOWN · Khóa ghi được giữ."),
                ),
                None,
                false,
            );
        }
    };
    match result {
        RecoveryResult::Committed(result) => {
            let (outcome, permit) = result.into_parts();
            let id = outcome.document_id();
            let mut draft_update = None;
            let released = if record.draft_id().is_none() {
                api.is_current()
                    && matches!(gate.release(permit).await, Ok(ReleaseResult::Released))
            } else {
                let settled = if is_receipt(&record) {
                    if let Some(receipts) = workflows.receipts {
                        receipts
                            .recover_committed(&gate, &api.client, api.generation, &outcome, permit)
                            .await
                    } else {
                        None
                    }
                } else if let Some(sales) = workflows.sales {
                    sales
                        .recover_committed(&gate, &api.client, api.generation, &outcome, permit)
                        .await
                } else {
                    None
                };
                draft_update = settled.map(Box::new);
                draft_update.is_some()
            };
            let message = if released {
                format!("COMMITTED · Đã đối soát kết quả của chứng từ {id}.")
            } else {
                format!("COMMITTED · Chứng từ {id}. Khóa ghi đang chờ cập nhật cục bộ.")
            };
            let document = match outcome.data() {
                OriginalOutcome::ReceiptDraft(data) => serde_json::to_string_pretty(data),
                OriginalOutcome::ReceiptPosted(data) => serde_json::to_string_pretty(data),
                OriginalOutcome::SalesDraft(data) => serde_json::to_string_pretty(data),
                OriginalOutcome::SalesPosted(data) => serde_json::to_string_pretty(data),
            }
            .ok();
            Event::Progress {
                message,
                evidence: None,
                released,
                document,
                draft_update,
            }
        }
        RecoveryResult::NotExecuted(terminal) => progress(
            format!(
                "NOT_EXECUTED · Hồ sơ đối soát {}.",
                terminal.certificate().case_id()
            ),
            Some(ReviewEvidence::Certificate(terminal)),
            false,
        ),
        RecoveryResult::Unknown(UnknownReason::NotObserved) => progress(
            "UNKNOWN · Máy chủ chưa quan sát thao tác này. Khóa ghi được giữ.",
            None,
            false,
        ),
        RecoveryResult::Unknown(_) => progress(
            "UNKNOWN · Máy chủ chưa cung cấp kết quả đủ để kết thúc theo dõi.",
            None,
            false,
        ),
    }
}

async fn readback(api: &CurrentApi, record: &PendingWrite) -> Option<String> {
    let kind = record.readback_kind()?;
    let Some(resource) = kind.catalog_resource() else {
        let users = api.list("/api/v1/security/users").await?;
        let roles = api.list("/api/v1/security/roles").await?;
        let user_names = observed_identities(&users, "userId", "username");
        let role_names = observed_identities(&roles, "roleId", "name");
        return Some(format!(
            "Danh sách hiện hành trên máy chủ · {} người dùng, {} vai trò.\nNgười dùng · {user_names}\nVai trò · {role_names}",
            users.len(),
            roles.len(),
        ));
    };
    let (client, generation, scope) = (&api.client, api.generation, &api.scope);
    match resource {
        "/api/v1/catalog/products" => {
            return find_catalog_item(
                record,
                move |id| async move { products::get(client, generation, scope, id).await.ok() },
                move |search: String, page| async move {
                    let response = products::list(
                        client,
                        generation,
                        scope,
                        Some(&search),
                        page,
                        READBACK_PAGE_SIZE,
                        true,
                    )
                    .await
                    .ok()?;
                    Some((response.items, response.total_count))
                },
            )
            .await;
        }
        "/api/v1/catalog/warehouses" => {
            return find_catalog_item(
                record,
                move |id| async move { warehouses::get(client, generation, scope, id).await.ok() },
                move |search: String, page| async move {
                    let response = warehouses::list(
                        client,
                        generation,
                        scope,
                        Some(&search),
                        page,
                        READBACK_PAGE_SIZE,
                        true,
                    )
                    .await
                    .ok()?;
                    Some((response.items, response.total_count))
                },
            )
            .await;
        }
        "/api/v1/catalog/customers" => {
            return find_catalog_item(
                record,
                move |id| async move { customers::get(client, generation, scope, id).await.ok() },
                move |search: String, page| async move {
                    let response = customers::list(
                        client,
                        generation,
                        scope,
                        Some(&search),
                        page,
                        READBACK_PAGE_SIZE,
                        true,
                    )
                    .await
                    .ok()?;
                    Some((response.items, response.total_count))
                },
            )
            .await;
        }
        _ => {}
    }
    let item = if let Some(target) = record.target_id() {
        let item = api.object(&format!("{resource}/{target}")).await?;
        (item["id"].as_i64() == Some(target)).then_some(item)?
    } else {
        let code = record.readback_code()?;
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("search", code)
            .append_pair("pageNumber", "1")
            .append_pair("pageSize", "50")
            .append_pair("includeInactive", "true")
            .finish();
        api.object(&format!("{resource}?{query}")).await?["items"]
            .as_array()?
            .iter()
            .find(|item| item["code"].as_str() == Some(code))?
            .clone()
    };
    let id = item["id"]
        .as_i64()
        .filter(|id| i32::try_from(*id).is_ok() && *id > 0)?;
    let code = item["code"].as_str()?;
    let name = item["name"].as_str()?;
    let active = if item["isActive"].as_bool()? {
        "Đang dùng"
    } else {
        "Đã ngừng"
    };
    Some(format!("{code} · {name} · {active} · ID {id}."))
}

const READBACK_PAGE_SIZE: i32 = 200;

trait ObservedCatalogItem {
    fn summary(&self) -> (&str, &str, i32, bool);

    fn details(&self) -> String {
        String::new()
    }
}

impl ObservedCatalogItem for Product {
    fn summary(&self) -> (&str, &str, i32, bool) {
        (&self.code, &self.name, self.id.get(), self.is_active)
    }
}

impl ObservedCatalogItem for Warehouse {
    fn summary(&self) -> (&str, &str, i32, bool) {
        (&self.code, &self.name, self.id.get(), self.is_active)
    }

    fn details(&self) -> String {
        format!("\nĐịa chỉ · {}", self.address.as_deref().unwrap_or("—"))
    }
}

impl ObservedCatalogItem for Customer {
    fn summary(&self) -> (&str, &str, i32, bool) {
        (&self.code, &self.name, self.id.get(), self.is_active)
    }

    fn details(&self) -> String {
        format!(
            "\nĐịa chỉ · {}\nĐiện thoại · {}\nMã số thuế · {}",
            self.address.as_deref().unwrap_or("—"),
            self.phone.as_deref().unwrap_or("—"),
            self.tax_code.as_deref().unwrap_or("—")
        )
    }
}

fn describe_item(item: &impl ObservedCatalogItem) -> String {
    let (code, name, id, active) = item.summary();
    let active = if active {
        "Đang dùng"
    } else {
        "Đã ngừng"
    };
    format!("{code} · {name} · {active} · ID {id}.{}", item.details())
}

async fn find_catalog_item<T, Get, Page>(
    record: &PendingWrite,
    get: impl FnOnce(i32) -> Get,
    list: impl Fn(String, i32) -> Page,
) -> Option<String>
where
    T: ObservedCatalogItem,
    Get: Future<Output = Option<T>> + Send,
    Page: Future<Output = Option<(Vec<T>, i64)>> + Send,
{
    if let Some(id) = record.target_id() {
        return get(i32::try_from(id).ok()?)
            .await
            .as_ref()
            .map(describe_item);
    }
    let code = record.readback_code()?;
    const MAX_PAGES: i32 = 5;
    for page in 1..=MAX_PAGES {
        let (items, total_count) = list(code.trim().to_owned(), page).await?;
        if let Some(item) = items.iter().find(|item| item.summary().0 == code) {
            return Some(describe_item(item));
        }
        if i64::from(page) * i64::from(READBACK_PAGE_SIZE) >= total_count {
            break;
        }
    }
    None
}

fn observed_identities(items: &[Value], id: &str, name: &str) -> String {
    items
        .iter()
        .filter_map(|row| Some(format!("{} ({})", row[name].as_str()?, row[id].as_i64()?)))
        .take(12)
        .collect::<Vec<_>>()
        .join(", ")
}

async fn fetch_baseline(api: &CurrentApi, record: &PendingWrite) -> Option<Value> {
    if is_receipt(record) {
        let data = if let Some(id) = record.target_id() {
            let receipt = receipt::get(&api.client, api.generation, &api.scope, id)
                .await
                .ok()?;
            serde_json::to_value(receipt).ok()?
        } else {
            let receipts = receipt::list(
                &api.client,
                api.generation,
                &api.scope,
                receipt::ReceiptListQuery {
                    page_size: 1,
                    ..Default::default()
                },
            )
            .await
            .ok()?;
            serde_json::to_value(receipts).ok()?
        };
        return api.is_current().then_some(data);
    }
    if record.scope() != &api.scope {
        return None;
    }
    SalesWorkflow::review_baseline(&api.client, api.generation, record).await
}

fn reviewed_baseline(record: &PendingWrite, terminal: TerminalEvidence, data: Value) -> Event {
    let summary = if let Some(id) = record.target_id() {
        format!(
            "Đã tải chứng từ {id} từ máy chủ · {}.",
            data["status"].as_str().unwrap_or("trạng thái hiện hành")
        )
    } else {
        "Đã tải trang chứng từ hiện hành được phép đọc.".to_owned()
    };
    progress(
        summary,
        Some(ReviewEvidence::Baseline(terminal, data)),
        false,
    )
}

async fn load_baseline(api: CurrentApi, record: PendingWrite, terminal: TerminalEvidence) -> Event {
    if let Some(data) = fetch_baseline(&api, &record).await {
        return reviewed_baseline(&record, terminal, data);
    }
    progress(
        "Không đọc được dữ liệu hiện hành với phiên này. Khóa ghi được giữ.",
        Some(ReviewEvidence::Certificate(terminal)),
        false,
    )
}

async fn confirm(
    gate: WriteGate,
    workflows: DocumentRecovery,
    api: CurrentApi,
    record: PendingWrite,
    reviewed: TerminalEvidence,
    displayed_data: Value,
) -> Event {
    let retry = || {
        progress(
            "Chưa thể hoàn tất đối soát. Hãy kiểm tra lại thao tác gốc.",
            None,
            false,
        )
    };
    if record.draft_id().is_some() && !is_receipt(&record) {
        let Some(sales) = workflows.sales else {
            return retry();
        };
        return match sales
            .confirm_not_executed(
                &gate,
                &api.client,
                api.generation,
                &reviewed,
                &displayed_data,
            )
            .await
        {
            SalesTerminalConfirmation::Settled(stored) => confirmed(Some(Box::new(stored))),
            SalesTerminalConfirmation::ReviewAgain(terminal, data) => {
                reviewed_baseline(&record, terminal, data)
            }
            SalesTerminalConfirmation::StillFenced => retry(),
        };
    }
    let RecoveryResult::NotExecuted(terminal) =
        web5::resolve(&api.client, api.generation, &record).await
    else {
        return retry();
    };
    if terminal.certificate() != reviewed.certificate() {
        return retry();
    }
    let Some(fresh_data) = fetch_baseline(&api, &record).await else {
        return retry();
    };
    if fresh_data != displayed_data {
        return reviewed_baseline(&record, terminal, fresh_data);
    }
    let Some(permit) = record.journal_kind().and_then(|kind| {
        let baseline = AuthorizedBaseline::verified(
            &record,
            terminal.certificate(),
            &api.scope,
            kind,
            record.target_id(),
        )?;
        terminal.authorize(&record, &baseline)
    }) else {
        return retry();
    };
    if !api.is_current() {
        return retry();
    }
    let draft_update = if record.draft_id().is_some() {
        let Some(receipts) = workflows.receipts else {
            return retry();
        };
        let detail: Option<ReceiptDetail> = if record.target_id().is_some() {
            let Ok(detail) = serde_json::from_value(fresh_data) else {
                return retry();
            };
            Some(detail)
        } else {
            None
        };
        let Some(settled) = receipts
            .recover_not_executed(&gate, &api.client, api.generation, permit, detail.as_ref())
            .await
        else {
            return retry();
        };
        Some(Box::new(settled))
    } else {
        if !matches!(gate.release(permit).await, Ok(ReleaseResult::Released)) {
            return retry();
        }
        None
    };
    confirmed(draft_update)
}

fn confirmed(draft_update: Option<Box<StoredDraft>>) -> Event {
    Event::Progress {
        message: "Đã xác nhận ý định cũ chưa thực hiện. Bản nháp được giữ để bạn xem lại và gửi theo thao tác mới.".into(),
        evidence: None,
        released: true,
        document: None,
        draft_update,
    }
}
