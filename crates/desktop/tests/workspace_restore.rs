use std::{
    cell::RefCell,
    collections::VecDeque,
    fs,
    path::Path,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use client_core::{
    drafts::{Draft, DraftBody, DraftId, Scope, StoredDraft},
    workspace::{Effect, Failure, Message, Outcome, Workspace},
};
use egui::{Event, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use mydmsvn_desktop::{
    app::configure_fonts,
    dock::{Feature, TabId},
    receipt_workflow::ReceiptWorkflow,
    shell::{Shell, render},
    storage::{
        Command, Reply, Runner, Worker,
        drafts::{DraftStore, Error},
        layout::{self, Layout, Pane, TabDescriptor},
    },
};
use rusqlite::{Connection, TransactionBehavior};

const EPOCH: &str = "11111111-2222-4333-8444-555555555555";

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context("https://example.test", EPOCH, actor).unwrap()
}

fn receipt(name: &str) -> Draft {
    let mut draft = Draft::receipt_sample();
    let DraftBody::ReceiptSample(lines) = &mut draft.body else {
        panic!("expected an RD-01B sample draft");
    };
    lines[0].cells = [name.into(), "2.5000".into()];
    draft
}

fn app_harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        // egui_dock's pointer splitter remains unnamed.
        .with_accessibility_check(false)
        .build_ui_state(render, shell)
}

fn worker_harness(directory: &Path, scope: Scope) -> Harness<'static, Shell> {
    let mut shell = Shell::with_runner(Worker::start(directory.to_owned(), || {}).unwrap());
    shell.set_authenticated_scope(Some(scope));
    app_harness(shell)
}

fn wait_for(harness: &mut Harness<'_, Shell>, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.run();
        if harness.query_by_label(label).is_some() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn click(harness: &mut Harness<'_, Shell>, label: &str) {
    harness.get_by_label(label).click();
    harness.run();
}

fn open(harness: &mut Harness<'_, Shell>, label: &str) {
    click(harness, "Tính năng");
    harness.get_by_role_and_label(Role::Button, label).click();
    harness.run();
}

fn workspace_command(harness: &mut Harness<'_, Shell>, label: &str) {
    click(harness, "Không gian làm việc");
    click(harness, label);
}

fn type_text(harness: &mut Harness<'_, Shell>, text: &str) {
    harness.event(Event::Text(text.into()));
    harness.run();
}

fn item(harness: &Harness<'_, Shell>) -> String {
    harness
        .get_by_label("Tên mặt hàng, dòng 1")
        .value()
        .unwrap()
}

#[test]
fn sqlite_commit_failure_rolls_back_content_and_revision_across_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("drafts.sqlite3");
    let owner = scope(1);
    let draft = receipt("Gạo");
    let mut store = DraftStore::open(&path).unwrap();
    assert_eq!(store.save(&owner, &draft, 0).unwrap(), 1);
    let injector = Connection::open(&path).unwrap();
    let version: i64 = injector
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 2);
    injector
        .execute_batch(
            "CREATE TABLE referenced_drafts (id TEXT PRIMARY KEY);
         CREATE TABLE invalid_after_update (
            id TEXT REFERENCES referenced_drafts (id) DEFERRABLE INITIALLY DEFERRED
         );
         CREATE TRIGGER fail_commit AFTER UPDATE ON drafts BEGIN
            INSERT INTO invalid_after_update VALUES (new.draft_id);
         END;",
        )
        .unwrap();
    let edited = Draft {
        id: draft.id,
        body: receipt("Chè").body,
    };
    assert!(matches!(store.save(&owner, &edited, 1), Err(Error::Sql(_))));
    drop(store);
    let mut store = DraftStore::open(&path).unwrap();
    assert_eq!(
        store.restore(&owner).unwrap(),
        vec![StoredDraft { draft, revision: 1 }]
    );
    let failed_writes: i64 = injector
        .query_row("SELECT count(*) FROM invalid_after_update", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(failed_writes, 0);
    injector.execute_batch("DROP TRIGGER fail_commit;").unwrap();
    assert_eq!(store.save(&owner, &edited, 1).unwrap(), 2);
    assert!(matches!(
        store.save(&owner, &edited, 1),
        Err(Error::RevisionConflict)
    ));
    assert_eq!(
        store.restore(&owner).unwrap(),
        vec![StoredDraft {
            draft: edited,
            revision: 2
        }]
    );
}

#[test]
fn sqlite_and_layout_isolate_origin_epoch_and_actor_and_reject_unknown_versions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("drafts.sqlite3");
    let owner = scope(1);
    let mut store = DraftStore::open(&path).unwrap();
    let draft = receipt("Cà phê");
    assert_eq!(store.save(&owner, &draft, 0).unwrap(), 1);
    let layout = one_tab(&draft).1;
    layout::save(directory.path(), &owner, layout.clone()).unwrap();
    for other in [
        scope(2),
        Scope::from_verified_context("https://other.test", EPOCH, 1).unwrap(),
        Scope::from_verified_context(
            "https://example.test",
            "01111111-2222-4333-8444-555555555555",
            1,
        )
        .unwrap(),
    ] {
        assert!(store.restore(&other).unwrap().is_empty());
        assert!(matches!(
            store.delete(&other, draft.id, 1),
            Err(Error::RevisionConflict)
        ));
        assert!(layout::load(directory.path(), &other).unwrap().is_none());
        // Even if a file is placed at another owner's exact path, its scope must match.
        fs::copy(
            layout::path(directory.path(), &owner),
            layout::path(directory.path(), &other),
        )
        .unwrap();
        assert!(layout::load(directory.path(), &other).is_err());
    }
    assert_eq!(store.restore(&owner).unwrap().len(), 1);
    let layout_path = layout::path(directory.path(), &owner);
    let mut foreign_layout: serde_json::Value =
        serde_json::from_slice(&fs::read(&layout_path).unwrap()).unwrap();
    foreign_layout["version"] = 99.into();
    fs::write(&layout_path, serde_json::to_vec(&foreign_layout).unwrap()).unwrap();
    assert!(layout::load(directory.path(), &owner).is_err());
    drop(store);
    let inspector = Connection::open(&path).unwrap();
    inspector.pragma_update(None, "user_version", 99).unwrap();
    assert!(matches!(
        DraftStore::open(&path),
        Err(Error::UnsupportedSchema(99))
    ));
    let rows: i64 = inspector
        .query_row("SELECT count(*) FROM drafts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1);
}

fn one_tab(draft: &Draft) -> (TabId, Layout) {
    let mut workspace = Workspace::default();
    let (id, _) = workspace.new_receipt();
    (
        id,
        Layout {
            active: Some(id),
            root: Some(Pane::Tabs {
                active: id,
                tabs: vec![TabDescriptor {
                    id,
                    feature: Feature::Receipt,
                    draft: Some(draft.id),
                }],
            }),
        },
    )
}

#[test]
fn receipt_editor_can_save_and_reopen_local_edits_without_a_network_session() {
    let directory = tempfile::tempdir().unwrap();
    let owner = scope(1);
    let path = directory.path().join("workspace.sqlite3");
    let shell = || {
        let mut shell =
            Shell::with_runner(Worker::start(directory.path().to_owned(), || {}).unwrap())
                .with_receipts(ReceiptWorkflow::new(path.clone()));
        // A verified owner remains available while the connection is down.
        shell.set_authenticated_scope(Some(owner.clone()));
        shell.set_online(false);
        app_harness(shell)
    };
    // Hold a real SQLite writer lock through the first frame so this covers
    // asynchronous restore even when the workstation is faster than CI.
    let mut blocker = Connection::open(&path).unwrap();
    let lock = blocker
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let mut harness = shell();
    assert!(
        harness
            .query_by_label("Đang khôi phục bản nháp cục bộ…")
            .is_some()
    );
    lock.rollback().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness
        .query_by_label("Đang khôi phục bản nháp cục bộ…")
        .is_some()
    {
        assert!(
            Instant::now() < deadline,
            "SQLite restore must finish before opening Receipt"
        );
        harness.run();
        thread::sleep(Duration::from_millis(10));
    }
    open(&mut harness, "Phiếu nhập");
    harness
        .get_by_role_and_label(Role::TextInput, "Ngày chứng từ")
        .click();
    harness.run();
    type_text(&mut harness, "2026-12-01");
    harness
        .get_by_role_and_label(Role::TextInput, "Ghi chú")
        .click();
    harness.run();
    type_text(&mut harness, "Gạo thử nghiệm khi mất mạng");
    click(&mut harness, "Thêm dòng");
    let draft = harness.state().active_tab().unwrap().draft_id().unwrap();
    click(&mut harness, "Lưu bản nháp cục bộ");
    wait_for(&mut harness, "Đã lưu cục bộ · bản 1");
    harness.key_press_modifiers(Modifiers::CTRL, Key::W);
    harness.run();
    click(&mut harness, "Bản nháp cục bộ");
    let prefix = draft.as_uuid().simple().to_string();
    click(&mut harness, &format!("Mở bản nháp {}", &prefix[..8]));
    assert_eq!(
        harness
            .get_by_role_and_label(Role::TextInput, "Ghi chú")
            .value()
            .as_deref(),
        Some("Gạo thử nghiệm khi mất mạng")
    );
    let reopened = harness.state().active_tab().unwrap().id();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !layout::load(&directory.path().join("layout"), &owner)
        .is_ok_and(|layout| layout.is_some_and(|layout| layout.active == Some(reopened)))
    {
        assert!(
            Instant::now() < deadline,
            "the reopened tab must be saved in the layout"
        );
        harness.run();
        thread::sleep(Duration::from_millis(10));
    }
    drop(harness);

    let mut restarted = shell();
    wait_for(&mut restarted, "Đã lưu cục bộ · bản 1");
    assert_eq!(
        restarted.state().active_tab().unwrap().draft_id(),
        Some(draft)
    );
    assert_eq!(
        restarted
            .get_by_role_and_label(Role::TextInput, "Ngày chứng từ")
            .value()
            .as_deref(),
        Some("2026-12-01")
    );
    assert_eq!(
        restarted
            .get_by_role_and_label(Role::TextInput, "Ghi chú")
            .value()
            .as_deref(),
        Some("Gạo thử nghiệm khi mất mạng")
    );
    let stored = DraftStore::open(&path)
        .unwrap()
        .get(&owner, draft)
        .unwrap()
        .unwrap();
    let DraftBody::Receipt(receipt) = stored.draft.body else {
        panic!("expected saved Receipt")
    };
    assert_eq!(receipt.lines.len(), 2);
    assert!(receipt.baseline().is_none());
}

#[test]
fn native_runner_persists_split_workspace_restores_after_corruption_and_reset_and_deletes_explicitly()
 {
    let directory = tempfile::tempdir().unwrap();
    let owner = scope(1);
    let mut harness = worker_harness(directory.path(), owner.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness
        .query_by_label("Đang khôi phục bản nháp cục bộ…")
        .is_some()
    {
        assert!(Instant::now() < deadline);
        harness.run();
        thread::sleep(Duration::from_millis(10));
    }
    open(&mut harness, "Danh mục hàng hóa");
    open(&mut harness, "Phiếu nhập");
    let original_tab = harness.state().active_tab().unwrap().id();
    let draft = harness.state().active_tab().unwrap().draft_id().unwrap();
    type_text(&mut harness, "Cà phê");
    click(&mut harness, "Lưu bản nháp cục bộ");
    wait_for(&mut harness, "Đã lưu cục bộ · bản 1");
    workspace_command(&mut harness, "Tách sang phải");
    assert_eq!(harness.state().pane_count(), 2);
    // Let the acknowledgement for any previous layout flush and enqueue the new split.
    let layout_dir = directory.path().join("layout");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !layout::load(&layout_dir, &owner).is_ok_and(|layout| {
        layout.is_some_and(|layout| matches!(layout.root, Some(Pane::Split { .. })))
    }) {
        assert!(Instant::now() < deadline);
        harness.run();
        thread::sleep(Duration::from_millis(10));
    }
    drop(harness);

    let mut harness = worker_harness(directory.path(), owner.clone());
    wait_for(&mut harness, "Đã lưu cục bộ · bản 1");
    assert_eq!(harness.state().active_tab().unwrap().id(), original_tab);
    assert_eq!(harness.state().pane_count(), 2);
    assert_eq!(item(&harness), "Cà phê");
    drop(harness);

    fs::write(layout::path(&layout_dir, &owner), b"broken JSON").unwrap();
    let mut harness = worker_harness(directory.path(), owner.clone());
    wait_for(
        &mut harness,
        "Đã dùng bố cục mặc định để mở không gian làm việc.",
    );
    assert_eq!(harness.state().pane_count(), 1);
    assert_eq!(
        harness.state().active_tab().unwrap().draft_id(),
        Some(draft)
    );
    assert_eq!(item(&harness), "Cà phê");

    let previous = harness.state().active_tab().unwrap().id();
    workspace_command(&mut harness, "Đặt lại bố cục");
    assert_eq!(
        harness.state().active_tab().unwrap().draft_id(),
        Some(draft)
    );
    harness.key_press_modifiers(Modifiers::CTRL, Key::W);
    harness.run();
    click(&mut harness, "Bản nháp cục bộ");
    let prefix = draft.as_uuid().simple().to_string();
    click(&mut harness, &format!("Mở bản nháp {}", &prefix[..8]));
    assert_ne!(harness.state().active_tab().unwrap().id(), previous);
    assert_eq!(item(&harness), "Cà phê");

    harness.key_press_modifiers(Modifiers::CTRL, Key::W);
    harness.run();
    click(&mut harness, "Bản nháp cục bộ");
    click(&mut harness, &format!("Xóa bản nháp {}", &prefix[..8]));
    click(&mut harness, "Xác nhận xóa bản nháp");
    click(&mut harness, "Bản nháp cục bộ");
    wait_for(&mut harness, "Không có bản nháp đã đóng.");
    drop(harness);
    assert!(
        DraftStore::open(&directory.path().join("workspace.sqlite3"))
            .unwrap()
            .restore(&owner)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn worker_drains_accepted_local_writes_on_shutdown_without_polling() {
    let directory = tempfile::tempdir().unwrap();
    let owner = scope(1);
    let mut workspace = Workspace::default();
    let mut worker = Worker::start(directory.path().to_owned(), || {}).unwrap();
    let restore = workspace
        .update(Message::Session(Some(owner.clone())))
        .unwrap();
    worker.submit(Command::Draft(restore)).unwrap();
    let mut ids = Vec::new();
    for _ in 0..4 {
        let (tab, id) = workspace.new_receipt();
        ids.push(id);
        let save = workspace.update(Message::Save(tab)).unwrap();
        worker.submit(Command::Draft(save)).unwrap();
    }
    drop(worker);
    let store = DraftStore::open(&directory.path().join("workspace.sqlite3")).unwrap();
    let stored: Vec<_> = store
        .restore(&owner)
        .unwrap()
        .into_iter()
        .map(|record| record.draft.id)
        .collect();
    ids.sort();
    assert_eq!(stored, ids);
}

#[derive(Default)]
struct FakeState {
    commands: Vec<Command>,
    replies: VecDeque<Reply>,
    rejection: Option<Failure>,
}

#[derive(Clone, Default)]
struct FakeRunner(Rc<RefCell<FakeState>>);

impl Runner for FakeRunner {
    fn submit(&mut self, command: Command) -> Result<(), Failure> {
        let mut state = self.0.borrow_mut();
        if let Some(failure) = state.rejection.take() {
            return Err(failure);
        }
        state.commands.push(command);
        Ok(())
    }

    fn poll(&mut self) -> Option<Reply> {
        self.0.borrow_mut().replies.pop_front()
    }
}

impl FakeRunner {
    fn reply_to_restore(&self, draft: Option<(Draft, Layout)>) {
        let mut state = self.0.borrow_mut();
        let Some(Command::Draft(Effect::Restore(task))) = state.commands.pop() else {
            panic!("expected restore");
        };
        let (drafts, layout) = match draft {
            Some((draft, layout)) => (vec![StoredDraft { draft, revision: 1 }], Some(layout)),
            None => (Vec::new(), None),
        };
        state.replies.push_back(Reply::Restored(
            task,
            Ok(Outcome::Restored(drafts)),
            Ok(layout),
        ));
    }
}

#[test]
fn full_queue_and_failed_save_keep_the_editor_and_require_an_explicit_retry() {
    let runner = FakeRunner::default();
    let mut shell = Shell::with_runner(runner.clone());
    shell.set_authenticated_scope(Some(scope(1)));
    runner.reply_to_restore(None);
    let mut harness = app_harness(shell);
    open(&mut harness, "Phiếu nhập");
    type_text(&mut harness, "Cà phê");

    runner.0.borrow_mut().rejection = Some(Failure::Busy);
    click(&mut harness, "Lưu bản nháp cục bộ");
    assert!(
        harness
            .query_by_label("Hàng đợi lưu trữ đang bận. Vui lòng thử lại.")
            .is_some()
    );
    assert_eq!(item(&harness), "Cà phê");
    click(&mut harness, "Lưu bản nháp cục bộ");
    assert!(harness.query_by_label("Đang lưu bản nháp…").is_some());
    let Some(Command::Draft(Effect::Save { task, .. })) = runner.0.borrow_mut().commands.pop()
    else {
        panic!("expected explicit save");
    };
    runner
        .0
        .borrow_mut()
        .replies
        .push_back(Reply::Draft(task, Err(Failure::Storage)));
    harness.run();
    assert!(
        harness
            .query_by_label("Lưu bản nháp thất bại. Nội dung đang sửa vẫn còn.")
            .is_some()
    );
    assert_eq!(item(&harness), "Cà phê");
    harness.state_mut().set_online(false);
    harness.state_mut().set_online(true);
    harness.run();
    assert!(runner.0.borrow().commands.is_empty());
}

#[test]
fn reauthentication_of_the_same_owner_keeps_unsaved_edits_and_never_submits_them() {
    use mydmsvn_desktop::shell::SessionConnection;

    let activate = |scope, discard_unsaved| SessionConnection::Active {
        scope: Some(scope),
        login_attempt: 1,
        discard_unsaved,
    };
    let runner = FakeRunner::default();
    let mut shell = Shell::with_runner(runner.clone());
    shell.sync_connection(activate(scope(1), false));
    runner.reply_to_restore(None);
    let mut harness = app_harness(shell);
    open(&mut harness, "Phiếu nhập");
    let tab = harness.state().active_tab().unwrap().id();
    type_text(&mut harness, "Chưa lưu");

    harness
        .state_mut()
        .sync_connection(SessionConnection::Reconnecting);
    harness.run();
    assert_eq!(item(&harness), "Chưa lưu");
    harness
        .state_mut()
        .sync_connection(activate(scope(1), false));
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), tab);
    assert_eq!(item(&harness), "Chưa lưu");
    assert!(runner.0.borrow().commands.is_empty());

    let changed_epoch =
        Scope::from_verified_context(scope(1).origin(), "33333333-3333-4333-8333-333333333333", 1)
            .unwrap();
    harness
        .state_mut()
        .sync_connection(activate(changed_epoch.clone(), false));
    harness.run();
    assert_eq!(item(&harness), "Chưa lưu");
    assert!(runner.0.borrow().commands.is_empty());
    harness
        .state_mut()
        .sync_connection(activate(changed_epoch, true));
    harness.run();
    assert!(harness.state().active_tab().is_none());
    runner.reply_to_restore(None);
    harness.run();
    assert!(harness.state().active_tab().is_none());
}

#[test]
fn legacy_accounts_do_not_share_unscoped_editors() {
    use mydmsvn_desktop::shell::SessionConnection;

    let legacy = |login_attempt| SessionConnection::Active {
        scope: None,
        login_attempt,
        discard_unsaved: false,
    };
    let mut harness = app_harness(Shell::default());
    harness.state_mut().sync_connection(legacy(1));
    open(&mut harness, "Phiếu nhập");
    type_text(&mut harness, "LEGACY-OWNER-A");
    harness.state_mut().sync_connection(legacy(1));
    harness.run();
    assert_eq!(item(&harness), "LEGACY-OWNER-A");

    harness
        .state_mut()
        .sync_connection(SessionConnection::Reconnecting);
    harness.run();
    assert_eq!(item(&harness), "LEGACY-OWNER-A");
    harness.state_mut().sync_connection(legacy(2));
    harness.run();
    assert!(harness.state().active_tab().is_none());

    open(&mut harness, "Phiếu nhập");
    type_text(&mut harness, "LEGACY-OWNER-B");
    harness
        .state_mut()
        .sync_connection(SessionConnection::SignedOut);
    harness.run();
    assert!(harness.state().active_tab().is_none());
}

#[test]
fn login_panel_masks_credentials_and_rejects_insecure_origin() {
    use mydmsvn_desktop::session_ui::SessionUi;

    fn contains_text(shape: &egui::Shape, text: &str) -> bool {
        match shape {
            egui::Shape::Text(shape) => shape.galley.text().contains(text),
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains_text(shape, text)),
            _ => false,
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let worker = Worker::start(directory.path().to_owned(), || {}).unwrap();
    let session = SessionUi::new(worker.runtime_handle(), egui::Context::default());
    let shell = Shell::with_runner(worker).with_session(session);
    let mut harness = app_harness(shell);

    click(&mut harness, "Máy chủ HTTPS");
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    harness.run();
    type_text(&mut harness, "http://insecure.invalid");
    click(&mut harness, "Tên đăng nhập");
    type_text(&mut harness, "marker");
    click(&mut harness, "Mật khẩu");
    let marker = "FAKE-CREDENTIAL-RD02A";
    type_text(&mut harness, marker);
    assert!(
        !harness
            .get_by_label("Mật khẩu")
            .value()
            .as_deref()
            .is_some_and(|value| value.contains(marker))
    );
    assert!(
        harness
            .output()
            .shapes
            .iter()
            .all(|shape| !contains_text(&shape.shape, marker))
    );
    click(&mut harness, "Đăng nhập");
    assert!(
        harness
            .query_by_label("Kiểm tra địa chỉ máy chủ HTTPS và chế độ API.")
            .is_some()
    );
    assert!(!directory.path().join("workspace.sqlite3").exists());
}

#[test]
fn switching_scope_clears_editor_undo_even_when_persisted_tab_ids_match() {
    let runner = FakeRunner::default();
    let a = receipt("Owner A");
    let b = receipt("Owner B");
    let (tab, layout_a) = one_tab(&a);
    let (same_tab, layout_b) = one_tab(&b);
    assert_eq!(tab, same_tab);

    let mut shell = Shell::with_runner(runner.clone());
    shell.set_authenticated_scope(Some(scope(1)));
    runner.reply_to_restore(Some((a, layout_a)));
    let mut harness = app_harness(shell);
    wait_for(&mut harness, "Đã lưu cục bộ · bản 1");
    assert_eq!(item(&harness), "Owner A");
    type_text(&mut harness, " private");
    assert!(item(&harness).contains("private"));
    harness.state_mut().set_authenticated_scope(Some(scope(2)));
    runner.reply_to_restore(Some((b, layout_b)));
    wait_for(&mut harness, "Đã lưu cục bộ · bản 1");
    assert_eq!(harness.state().active_tab().unwrap().id(), tab);
    assert_eq!(item(&harness), "Owner B");

    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::Z);
    harness.run();
    assert_eq!(item(&harness), "Owner B");
}

#[test]
fn layout_persists_the_active_saved_tab_when_an_earlier_new_draft_is_filtered() {
    let runner = FakeRunner::default();
    let mut shell = Shell::with_runner(runner.clone());
    shell.set_authenticated_scope(Some(scope(1)));
    runner.reply_to_restore(None);
    let mut harness = app_harness(shell);
    open(&mut harness, "Phiếu nhập");
    let transient = harness.state().active_tab().unwrap().id();
    open(&mut harness, "Phiếu nhập");
    let active = harness.state().active_tab().unwrap().id();
    click(&mut harness, "Lưu bản nháp cục bộ");
    let Some(Command::Draft(Effect::Save { task, .. })) = runner.0.borrow_mut().commands.pop()
    else {
        panic!("expected save");
    };
    runner
        .0
        .borrow_mut()
        .replies
        .push_back(Reply::Draft(task, Ok(Outcome::Saved(1))));
    open(&mut harness, "Danh mục hàng hóa");
    let catalog = harness.state().active_tab().unwrap().id();
    let Some(Command::Layout(context, _)) = runner.0.borrow_mut().commands.pop() else {
        panic!("expected layout");
    };
    runner
        .0
        .borrow_mut()
        .replies
        .push_back(Reply::Layout(context, Ok(())));
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), active);
    let (tabs, selected, global) = loop {
        let Some(Command::Layout(context, layout)) = runner.0.borrow_mut().commands.pop() else {
            panic!("expected latest layout");
        };
        if layout.active == Some(active) {
            let Some(Pane::Tabs {
                tabs,
                active: selected,
            }) = layout.root
            else {
                panic!("expected a single pane");
            };
            break (tabs, selected, layout.active);
        }
        assert_eq!(layout.active, Some(catalog));
        runner
            .0
            .borrow_mut()
            .replies
            .push_back(Reply::Layout(context, Ok(())));
        harness.run();
    };
    assert_eq!(selected, active);
    assert_eq!(global, Some(active));
    assert_eq!(
        tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
        vec![active, catalog]
    );
    assert!(tabs.iter().all(|tab| tab.id != transient));
}

#[test]
fn saved_draft_id_can_be_found_after_restart_without_layout() {
    let directory = tempfile::tempdir().unwrap();
    let owner = scope(1);
    let draft = receipt("Cà phê");
    let expected = draft.id;
    DraftStore::open(&directory.path().join("workspace.sqlite3"))
        .unwrap()
        .save(&owner, &draft, 0)
        .unwrap();
    let mut harness = worker_harness(directory.path(), owner);
    wait_for(&mut harness, "Đã lưu cục bộ · bản 1");
    let found: DraftId = harness.state().active_tab().unwrap().draft_id().unwrap();
    assert_eq!(found, expected);
}

#[test]
fn a_sqlite_write_failure_remains_visible_and_preserves_live_and_durable_buffers() {
    let directory = tempfile::tempdir().unwrap();
    let owner = scope(1);
    let original = receipt("Gạo");
    let database = directory.path().join("workspace.sqlite3");
    DraftStore::open(&database)
        .unwrap()
        .save(&owner, &original, 0)
        .unwrap();
    let injector = Connection::open(&database).unwrap();
    injector
        .execute_batch(
            "CREATE TRIGGER fail_write BEFORE UPDATE ON drafts
         BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
    let mut harness = worker_harness(directory.path(), owner.clone());
    wait_for(&mut harness, "Đã lưu cục bộ · bản 1");
    harness.get_by_label("Tên mặt hàng, dòng 1").focus();
    harness.run();
    type_text(&mut harness, " thêm");
    let edited = item(&harness);
    assert!(edited.contains("thêm"));
    click(&mut harness, "Lưu bản nháp cục bộ");
    wait_for(
        &mut harness,
        "Lưu bản nháp thất bại. Nội dung đang sửa vẫn còn.",
    );
    assert_eq!(item(&harness), edited);
    let durable = DraftStore::open(&database)
        .unwrap()
        .restore(&owner)
        .unwrap();
    assert_eq!(
        durable,
        vec![StoredDraft {
            draft: original,
            revision: 1
        }]
    );

    injector.execute_batch("DROP TRIGGER fail_write;").unwrap();
    click(&mut harness, "Lưu bản nháp cục bộ");
    wait_for(&mut harness, "Đã lưu cục bộ · bản 2");
    assert_eq!(item(&harness), edited);
}
