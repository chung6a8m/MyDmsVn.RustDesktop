use client_core::{
    drafts::{DraftBody, DraftId, Scope, StoredDraft},
    workspace::{Context as WorkspaceContext, Failure, Message, Status, Workspace},
};
use egui::{Event, Key, Modifiers, Ui};

use crate::{
    dock::{Dock, Feature, WorkspaceTab},
    document_ui::LocalDocumentUpdate,
    network_admission::{FeatureNetwork, NetworkAdmission},
    receipt_ui::ReceiptWiring,
    receipt_workflow::ReceiptWorkflow,
    recovery::WriteGate,
    recovery_ui::RecoveryUi,
    sales_ui::SalesWiring,
    sales_workflow::SalesWorkflow,
    session_ui::SessionUi,
    storage::{Command, Reply, Runner, layout::Layout},
};

#[derive(Default)]
pub struct Shell {
    dock: Dock,
    network: NetworkAdmission,
    workspace: Workspace,
    runner: Option<Box<dyn Runner>>,
    session: Option<SessionUi>,
    recovery: Option<RecoveryUi>,
    receipts: Option<ReceiptWiring>,
    sales: Option<SalesWiring>,
    legacy_session: Option<u64>,
    saved_layout: Option<Layout>,
    saving_layout: Option<Layout>,
    layout_failure: Option<Failure>,
    defaulted_layout: bool,
    delete_confirmation: Option<DraftId>,
    close_delayed: bool,
    catalog_exit: CatalogExit,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum CatalogExit {
    #[default]
    Idle,
    Confirming,
    Discarded,
}

pub enum SessionConnection {
    Active {
        scope: Option<Scope>,
        login_attempt: u64,
        discard_unsaved: bool,
    },
    Reconnecting,
    SignedOut,
}

impl Shell {
    pub fn with_runner(runner: impl Runner + 'static) -> Self {
        Self {
            runner: Some(Box::new(runner)),
            ..Self::default()
        }
    }

    pub fn with_session(mut self, session: SessionUi) -> Self {
        self.session = Some(session);
        self
    }

    pub fn with_recovery(
        mut self,
        gate: WriteGate,
        runtime: tokio::runtime::Handle,
        context: egui::Context,
    ) -> Self {
        self.recovery = Some(RecoveryUi::new(gate, runtime, context));
        self
    }

    pub fn with_receipts(mut self, workflow: ReceiptWorkflow) -> Self {
        if let Some(recovery) = self.recovery.as_mut() {
            recovery.set_receipts(workflow.clone());
        }
        self.receipts = Some(ReceiptWiring::new(workflow));
        self
    }

    pub fn with_sales(mut self, workflow: SalesWorkflow) -> Self {
        if let Some(recovery) = self.recovery.as_mut() {
            recovery.set_sales(workflow.clone());
        }
        self.sales = Some(SalesWiring::new(workflow));
        self
    }

    pub fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.runner
            .as_ref()
            .and_then(|runner| runner.runtime_handle())
    }

    pub fn active_tab(&self) -> Option<&WorkspaceTab> {
        self.dock.active_tab()
    }

    pub fn pane_count(&self) -> usize {
        self.dock.pane_count()
    }

    /// Session establishment is supplied by the authenticated transport.
    pub fn set_authenticated_scope(&mut self, scope: Option<Scope>) {
        self.saved_layout = None;
        self.saving_layout = None;
        self.layout_failure = None;
        self.defaulted_layout = false;
        self.delete_confirmation = None;
        self.dispatch(Message::Session(scope));
        self.dock = Dock::for_session(self.workspace.view_generation());
    }

    pub fn set_online(&mut self, online: bool) {
        self.dispatch(Message::ConnectivityChanged(online));
    }

    pub fn sync_connection(&mut self, connection: SessionConnection) {
        let current = self.workspace.context();
        match connection {
            SessionConnection::Active {
                scope,
                login_attempt,
                discard_unsaved,
            } => {
                let next_legacy = scope.is_none().then_some(login_attempt);
                let current_scope = current.as_ref().map(|context| context.scope());
                let changes_scope = current_scope != scope.as_ref();
                if changes_scope
                    && current_scope.is_some()
                    && !discard_unsaved
                    && self.has_unsaved_drafts()
                {
                    self.set_online(false);
                    return;
                }
                if changes_scope || self.legacy_session != next_legacy {
                    self.set_authenticated_scope(scope);
                }
                self.legacy_session = next_legacy;
                self.set_online(true);
            }
            SessionConnection::SignedOut => {
                if self.legacy_session.take().is_some() || current.is_some() {
                    self.set_authenticated_scope(None);
                }
                self.set_online(false);
            }
            SessionConnection::Reconnecting => self.set_online(false),
        }
    }

    fn feature_network(&self, context: &egui::Context) -> Option<FeatureNetwork> {
        if !self.workspace.online() {
            return None;
        }
        let workspace = self.workspace.context()?;
        let api = self.session.as_ref()?.authorized_for(workspace.scope())?;
        Some(FeatureNetwork {
            workspace,
            api,
            writes: self.recovery.as_ref().map(RecoveryUi::catalog_write_access),
            runtime: self.runtime_handle()?,
            context: context.clone(),
            admission: self.network.clone(),
        })
    }

    fn poll_document_updates(&mut self) {
        let context = self.workspace.context();
        let authorized = context
            .as_ref()
            .and_then(|context| self.session.as_ref()?.authorized_for(context.scope()));
        for receiver in [
            self.receipts.as_mut().map(|wiring| &mut wiring.received),
            self.sales.as_mut().map(|wiring| &mut wiring.received),
        ]
        .into_iter()
        .flatten()
        {
            for _ in 0..crate::storage::CAPACITY {
                let Ok(update) = receiver.try_recv() else {
                    break;
                };
                let current = context
                    .as_ref()
                    .filter(|context| **context == update.view.workspace)
                    .filter(|_| {
                        authorized
                            .as_ref()
                            .is_some_and(|api| api.generation == update.view.auth_generation)
                    });
                match update.outcome {
                    LocalDocumentUpdate::Settled { stored, applied } => {
                        let accepted = current.is_some_and(|context| {
                            apply_settlement(&mut self.workspace, context, stored)
                        });
                        let _ = applied.send(accepted);
                    }
                    LocalDocumentUpdate::Reload {
                        expected,
                        fresh,
                        result,
                    } => {
                        let accepted = current.is_some_and(|context| {
                            self.workspace.draft(expected.draft.id) == Some(&expected.draft)
                                && self.workspace.revision(expected.draft.id)
                                    == Some(expected.revision)
                                && reload_document(&mut self.workspace, context, fresh)
                        });
                        let _ = result.send(accepted);
                    }
                }
            }
        }
        if let Some(recovery) = self.recovery.as_mut() {
            for stored in [recovery.take_receipt_update(), recovery.take_sales_update()]
                .into_iter()
                .flatten()
            {
                if let Some(context) = context.as_ref().filter(|_| authorized.is_some()) {
                    apply_settlement(&mut self.workspace, context, stored);
                }
            }
        }
    }

    fn has_unsaved_drafts(&self) -> bool {
        self.dock.has_unsaved_catalogs()
            || self
                .workspace
                .drafts()
                .any(|draft| self.workspace.is_dirty(draft.id))
    }

    fn dispatch(&mut self, message: Message) {
        if let Some(effect) = self.workspace.update(message) {
            let task = effect.task().clone();
            if let Err(failure) = self.submit(Command::Draft(effect)) {
                self.workspace
                    .update(Message::Completed(task, Err(failure)));
            }
        }
    }

    fn submit(&mut self, command: Command) -> Result<(), Failure> {
        self.runner
            .as_mut()
            .ok_or(Failure::Unavailable)?
            .submit(command)
    }

    fn is_scoped(&self) -> bool {
        self.workspace.context().is_some()
    }

    fn poll(&mut self) {
        // At most one queue's worth of completed work per frame.
        for _ in 0..crate::storage::CAPACITY {
            let Some(reply) = self.runner.as_mut().and_then(|runner| runner.poll()) else {
                break;
            };
            match reply {
                Reply::Draft(task, result) => self.dispatch(Message::Completed(task, result)),
                Reply::Restored(task, result, layout) => {
                    if self.workspace.context().as_ref() != Some(&task.context) {
                        continue;
                    }
                    let previously_restored = self.workspace.is_restored();
                    self.dispatch(Message::Completed(task, result));
                    if !previously_restored && self.workspace.is_restored() {
                        self.finish_restore(layout);
                    }
                }
                Reply::Layout(context, result) => {
                    if self.workspace.context().as_ref() == Some(&context) {
                        let layout = self.saving_layout.take();
                        match result {
                            Ok(()) => self.saved_layout = layout,
                            Err(failure)
                                if layout.as_ref() == Some(&self.dock.layout(&self.workspace)) =>
                            {
                                self.layout_failure = Some(failure);
                            }
                            Err(_) => {}
                        }
                    }
                }
            }
        }
    }

    fn finish_restore(&mut self, layout: Result<Option<Layout>, Failure>) {
        let restored = match layout {
            Ok(Some(layout)) => {
                let restored = self.dock.restore_layout(&mut self.workspace, layout);
                self.defaulted_layout = !restored;
                restored
            }
            Ok(None) => false,
            Err(_) => {
                self.defaulted_layout = true;
                false
            }
        };
        if !restored {
            let drafts: Vec<_> = self.workspace.drafts().map(|draft| draft.id).collect();
            for draft in drafts {
                self.dock.reopen(&mut self.workspace, draft);
            }
        }
        self.saved_layout = Some(self.dock.layout(&self.workspace));
    }

    fn persist_layout(&mut self) {
        if !self.workspace.is_restored()
            || self.saving_layout.is_some()
            || self.layout_failure.is_some()
        {
            return;
        }
        let Some(context) = self.workspace.context() else {
            return;
        };
        let current = self.dock.layout(&self.workspace);
        if self.saved_layout.as_ref() != Some(&current) {
            match self.submit(Command::Layout(context, current.clone())) {
                Ok(()) => self.saving_layout = Some(current),
                Err(failure) => self.layout_failure = Some(failure),
            }
        }
    }

    fn finish_native_close(&mut self, context: &egui::Context, dirty_catalog: bool) {
        let requested = context.input(|input| input.viewport().close_requested());
        if requested && dirty_catalog && self.catalog_exit != CatalogExit::Discarded {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_delayed = false;
            self.catalog_exit = CatalogExit::Confirming;
            context.request_repaint();
            return;
        }
        let writing = self.saving_layout.is_some() || self.workspace.has_pending_draft_write();
        if requested && writing {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_delayed = true;
        } else if self.close_delayed && !writing {
            self.close_delayed = false;
            if self.layout_failure.is_none() && !self.workspace.has_failed_draft_write() {
                context.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                self.catalog_exit = CatalogExit::Idle;
            }
        }
    }

    fn show_catalog_exit(&mut self, context: &egui::Context) {
        if self.catalog_exit != CatalogExit::Confirming {
            return;
        }
        let dialog = egui::Modal::new(egui::Id::unique("catalog-exit")).show(context, |ui| {
            ui.label("Còn nội dung chưa lưu.");
            ui.horizontal(|ui| {
                if ui.button("Ở lại để tiếp tục sửa").clicked() {
                    ui.close();
                }
                ui.button("Thoát và bỏ thay đổi chưa lưu").clicked()
            })
            .inner
        });
        if dialog.inner {
            self.catalog_exit = CatalogExit::Discarded;
            self.close_delayed = true;
        } else if dialog.should_close() {
            self.catalog_exit = CatalogExit::Idle;
        }
    }

    fn save_active(&mut self) {
        if let Some(tab) = self.dock.active_tab() {
            self.dispatch(Message::Save(tab.id()));
        }
    }

    fn reset_layout(&mut self) {
        self.dock.reset_layout();
        self.saved_layout = None;
        self.layout_failure = None;
        self.defaulted_layout = false;
    }

    fn draft_toolbar(&mut self, ui: &mut Ui) {
        match self.workspace.restore_status() {
            Status::Working => {
                ui.label("Đang khôi phục bản nháp cục bộ…");
            }
            Status::Failed(failure) => {
                ui.label(failure_label(failure, "Khôi phục bản nháp thất bại."));
                if ui.button("Thử khôi phục lại").clicked() {
                    self.dispatch(Message::Restore);
                }
            }
            Status::Ready => {
                if let Some(draft) = self.dock.active_tab().and_then(WorkspaceTab::draft_id) {
                    let status = self.workspace.draft_status(draft).expect("open draft");
                    let dirty = self.workspace.is_dirty(draft);
                    let info = match status {
                        Status::Working => "Đang lưu bản nháp…".to_owned(),
                        Status::Failed(failure) => failure_label(
                            failure,
                            "Lưu bản nháp thất bại. Nội dung đang sửa vẫn còn.",
                        )
                        .to_owned(),
                        Status::Ready if dirty => "Bản nháp có thay đổi chưa lưu.".to_owned(),
                        Status::Ready => format!(
                            "Đã lưu cục bộ · bản {}",
                            self.workspace.revision(draft).unwrap_or(0)
                        ),
                    };
                    if ui
                        .add_enabled(
                            dirty && *status != Status::Working,
                            egui::Button::new("Lưu bản nháp cục bộ"),
                        )
                        .clicked()
                    {
                        self.save_active();
                    }
                    ui.label(info);
                }
                if self.defaulted_layout {
                    ui.label("Đã dùng bố cục mặc định để mở không gian làm việc.");
                }
                if let Some(failure) = &self.layout_failure {
                    ui.label(failure_label(failure, "Lưu bố cục thất bại."));
                    if ui.button("Thử lưu bố cục lại").clicked() {
                        self.layout_failure = None;
                    }
                }
            }
        }
    }

    fn confirm_delete(&mut self, context: &egui::Context) {
        let Some(draft) = self.delete_confirmation else {
            return;
        };
        let dialog = egui::Modal::new(egui::Id::unique(("confirm-delete-draft", draft))).show(
            context,
            |ui| {
                ui.label("Xóa bản nháp này khỏi bộ lưu trữ cục bộ?");
                ui.horizontal(|ui| {
                    if ui.button("Hủy xóa").clicked() {
                        ui.close();
                    }
                    ui.button("Xác nhận xóa bản nháp").clicked()
                })
                .inner
            },
        );
        if dialog.inner {
            self.dispatch(Message::Delete(draft));
            self.delete_confirmation = None;
        } else if dialog.should_close() {
            self.delete_confirmation = None;
        }
    }

    fn draft_menu(&mut self, ui: &mut Ui) {
        let drafts: Vec<_> = self
            .workspace
            .drafts()
            .filter(|draft| self.workspace.tab_for_draft(draft.id).is_none())
            .map(|draft| draft.id)
            .collect();
        if drafts.is_empty() {
            ui.label("Không có bản nháp đã đóng.");
        }
        for draft in drafts {
            let pending = self.workspace.is_deleting(draft);
            let label = draft.as_uuid().simple().to_string();
            ui.push_id(draft, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !pending,
                            egui::Button::new(format!("Mở bản nháp {}", &label[..8])),
                        )
                        .clicked()
                    {
                        self.dock.reopen(&mut self.workspace, draft);
                        self.delete_confirmation = None;
                        ui.close();
                    }
                    if ui
                        .add_enabled(!pending, egui::Button::new("Xóa bản nháp"))
                        .accessible_name(format!("Xóa bản nháp {}", &label[..8]))
                        .clicked()
                    {
                        self.delete_confirmation = Some(draft);
                        ui.close();
                    }
                });
                match self.workspace.draft_status(draft) {
                    Some(Status::Working) => {
                        ui.label(if pending {
                            "Đang xóa bản nháp…"
                        } else {
                            "Đang lưu bản nháp…"
                        });
                    }
                    Some(Status::Failed(failure)) => {
                        ui.label(failure_label(failure, "Thao tác bản nháp thất bại."));
                    }
                    _ => {}
                }
            });
        }
    }
}

fn apply_settlement(
    workspace: &mut Workspace,
    context: &WorkspaceContext,
    stored: StoredDraft,
) -> bool {
    match stored.draft.body {
        DraftBody::Receipt(_) => workspace.apply_receipt_baseline(context, stored),
        DraftBody::Sales(_) => workspace.apply_sales_baseline(context, stored),
        DraftBody::ReceiptSample(_) => false,
    }
}

fn reload_document(
    workspace: &mut Workspace,
    context: &WorkspaceContext,
    stored: StoredDraft,
) -> bool {
    match stored.draft.body {
        DraftBody::Receipt(_) => workspace.reload_receipt(context, stored),
        DraftBody::Sales(_) => workspace.reload_sales(context, stored),
        DraftBody::ReceiptSample(_) => false,
    }
}

fn failure_label<'a>(failure: &Failure, storage: &'a str) -> &'a str {
    match failure {
        Failure::Busy => "Hàng đợi lưu trữ đang bận. Vui lòng thử lại.",
        Failure::Unavailable => "Bộ lưu trữ cục bộ không khả dụng.",
        Failure::Storage => storage,
        Failure::RevisionConflict => {
            "Bản nháp đã thay đổi trong phiên khác. Nội dung trong phiên này vẫn còn."
        }
    }
}

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        render(ui, self);
        self.finish_native_close(ui.ctx(), self.has_unsaved_drafts());
    }
}

pub fn render(ui: &mut Ui, shell: &mut Shell) {
    shell.poll();
    let unsaved = shell.has_unsaved_drafts();
    let current = shell.workspace.context();
    if let Some(session) = shell.session.as_mut() {
        let connection = egui::Panel::top("desktop-session")
            .show(ui, |ui| {
                session.show(ui, unsaved, current.as_ref().map(|context| context.scope()))
            })
            .inner;
        shell.sync_connection(connection);
    }
    if let Some(recovery) = shell.recovery.as_mut() {
        let scope = shell
            .workspace
            .context()
            .map(|context| context.scope().clone());
        let api = scope
            .as_ref()
            .and_then(|scope| shell.session.as_ref()?.authorized_for(scope));
        recovery.sync(scope, api);
    }
    shell.poll_document_updates();
    shell
        .dock
        .sync_keyboard_focus(&shell.workspace, ui.memory(|memory| memory.focused()));
    let mut focus_menu = false;
    ui.input_mut(|input| {
        input.events.retain(|event| {
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                repeat,
                ..
            } = event
            else {
                return true;
            };
            match (*key, *modifiers) {
                (Key::Tab, m) if m.ctrl && !m.alt && !m.mac_cmd => {
                    if !repeat {
                        shell.dock.cycle(modifiers.shift);
                    }
                }
                (Key::W, m) if m.matches_exact(Modifiers::CTRL) => {
                    if !repeat {
                        shell.dock.close_active(&mut shell.workspace);
                    }
                }
                (Key::F6, Modifiers::NONE) => focus_menu = true,
                _ => return true,
            }
            false
        });
    });

    egui::Panel::top("desktop-navigation").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.strong("MyDmsVn");
            let ready = !shell.is_scoped() || shell.workspace.is_restored();
            ui.add_enabled_ui(ready, |ui| {
                let features = ui.menu_button("Tính năng", |ui| {
                    for feature in Feature::ALL {
                        if ui.button(feature.title()).clicked() {
                            shell.dock.open(
                                &mut shell.workspace,
                                feature,
                                shell.receipts.is_some(),
                                shell.sales.is_some(),
                            );
                            ui.close();
                        }
                    }
                });
                if focus_menu {
                    features.response.request_focus();
                }
                ui.menu_button("Không gian làm việc", |ui| workspace_menu(ui, shell));
                if shell.is_scoped() {
                    ui.menu_button("Bản nháp cục bộ", |ui| shell.draft_menu(ui));
                }
            });
            if let Some(recovery) = shell.recovery.as_mut() {
                recovery.toolbar(ui);
            }
        });
        if shell.is_scoped() {
            ui.horizontal_wrapped(|ui| shell.draft_toolbar(ui));
        }
    });

    egui::CentralPanel::default().show(ui, |ui| {
        if shell.dock.tabs().next().is_none() {
            ui.label("Mở tài liệu từ menu Tính năng.");
        } else {
            let network = shell.feature_network(ui.ctx());
            shell.dock.show(
                ui,
                &mut shell.workspace,
                network.as_ref(),
                shell.receipts.as_ref(),
                shell.sales.as_ref(),
            );
        }
    });
    shell.confirm_delete(ui.ctx());
    shell.persist_layout();
    if let Some(recovery) = shell.recovery.as_mut() {
        recovery.show(ui.ctx());
    }
    shell.show_catalog_exit(ui.ctx());
}

fn workspace_menu(ui: &mut Ui, shell: &mut Shell) {
    let dock = &mut shell.dock;
    let active = dock.active_tab().map(WorkspaceTab::id);
    let tabs: Vec<_> = dock.tabs().map(|tab| (tab.id(), tab.feature())).collect();
    for (id, feature) in tabs {
        let label = format!("{} · {}", feature.title(), id.get());
        if ui.selectable_label(active == Some(id), label).clicked() {
            dock.activate(id);
            ui.close();
        }
    }
    if active.is_some() {
        ui.separator();
    }
    let close = ui.add_enabled(active.is_some(), egui::Button::new("Đóng tab (Ctrl+W)"));
    let split = ui.add_enabled(dock.can_split(), egui::Button::new("Tách sang phải"));
    let has_split = dock.pane_count() > 1;
    let move_tab = ui.add_enabled(has_split, egui::Button::new("Chuyển sang vùng kế tiếp"));
    let expand = ui.add_enabled(has_split, egui::Button::new("Mở rộng vùng đang chọn"));
    let shrink = ui.add_enabled(has_split, egui::Button::new("Thu hẹp vùng đang chọn"));
    let reset = shell.is_scoped() && ui.button("Đặt lại bố cục").clicked();
    if close.clicked() {
        shell.dock.close_active(&mut shell.workspace);
    } else if split.clicked() {
        shell.dock.split_right();
    } else if move_tab.clicked() {
        shell.dock.move_to_next_pane();
    } else if expand.clicked() {
        shell.dock.resize_active_pane(0.1);
    } else if shrink.clicked() {
        shell.dock.resize_active_pane(-0.1);
    } else if reset {
        shell.reset_layout();
    } else {
        return;
    }
    ui.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{RawInput, ViewportCommand, ViewportEvent, ViewportId};

    #[test]
    fn native_close_waits_for_follow_up_layout_write() {
        let context = egui::Context::default();
        let mut close = RawInput::default();
        close
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .events
            .push(ViewportEvent::Close);
        let mut shell = Shell {
            saving_layout: Some(Layout {
                root: None,
                active: None,
            }),
            ..Shell::default()
        };

        let mut output = context.run_ui(close, |ui| shell.finish_native_close(ui.ctx(), false));
        output.textures_delta.clear();
        assert!(
            output.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::CancelClose))
        );

        // When a newer layout is submitted after the previous ack, native close keeps waiting.
        let mut output = context.run_ui(RawInput::default(), |ui| {
            shell.finish_native_close(ui.ctx(), false)
        });
        output.textures_delta.clear();
        assert!(
            !output.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::Close))
        );

        shell.saving_layout = None;
        let mut output = context.run_ui(RawInput::default(), |ui| {
            shell.finish_native_close(ui.ctx(), false)
        });
        output.textures_delta.clear();
        assert!(
            output.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::Close))
        );
    }

    #[test]
    fn a_native_close_request_cannot_discard_dirty_catalog_forms_without_confirmation() {
        let context = egui::Context::default();
        let mut close = RawInput::default();
        close
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .events
            .push(ViewportEvent::Close);
        let mut shell = Shell::default();
        let mut output = context.run_ui(close, |ui| shell.finish_native_close(ui.ctx(), true));
        output.textures_delta.clear();
        assert!(matches!(shell.catalog_exit, CatalogExit::Confirming));
        assert!(
            output.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::CancelClose))
        );

        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::app::configure_fonts)
            .build_ui_state(|ui, shell| shell.show_catalog_exit(ui.ctx()), shell);
        use egui_kittest::kittest::Queryable;
        harness.get_by_label("Ở lại để tiếp tục sửa").click();
        harness.run();
        assert!(matches!(harness.state().catalog_exit, CatalogExit::Idle));
        assert!(!harness.state().close_delayed);

        harness.state_mut().catalog_exit = CatalogExit::Confirming;
        harness.run();
        harness
            .get_by_label("Thoát và bỏ thay đổi chưa lưu")
            .click();
        harness.run();
        assert!(matches!(
            harness.state().catalog_exit,
            CatalogExit::Discarded
        ));
        assert!(harness.state().close_delayed);
        let mut output = context.run_ui(RawInput::default(), |ui| {
            harness.state_mut().finish_native_close(ui.ctx(), true);
        });
        output.textures_delta.clear();
        assert!(
            output.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .any(|command| matches!(command, ViewportCommand::Close))
        );
    }
}
