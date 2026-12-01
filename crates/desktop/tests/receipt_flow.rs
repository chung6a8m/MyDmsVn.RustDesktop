use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use mydmsvn_desktop::{
    app::configure_fonts,
    receipt_workflow::ReceiptWorkflow,
    shell::{Shell, render},
};

#[test]
fn native_receipt_configuration_opens_the_document_editor_in_the_shell() {
    let directory = tempfile::tempdir().unwrap();
    let shell = Shell::default().with_receipts(ReceiptWorkflow::new(
        directory.path().join("workspace.sqlite3"),
    ));
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(render, shell);
    harness.get_by_label("Tính năng").click();
    harness.run();
    harness.get_by_label("Phiếu nhập").click();
    harness.run();
    assert!(
        harness
            .query_by_role_and_label(Role::TextInput, "Ngày chứng từ")
            .is_some()
    );
    assert!(harness.query_by_label("Thêm dòng").is_some());
    assert!(harness.query_by_label("Lưu lên máy chủ").is_some());
    assert!(harness.query_by_label("Ghi sổ phiếu nhập").is_some());
    assert!(harness.query_by_label("Dữ liệu mẫu trong phiên").is_none());
}

#[test]
fn authenticated_owner_can_save_and_restore_a_receipt_without_network_activity() {
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    use client_core::drafts::Scope;
    use egui::Event;
    use mydmsvn_desktop::storage::Worker;

    fn offline(directory: &Path) -> Harness<'static, Shell> {
        let owner = Scope::from_verified_context(
            "https://example.test",
            "11111111-2222-4333-8444-555555555555",
            35,
        )
        .unwrap();
        let mut shell = Shell::with_runner(Worker::start(directory.to_owned(), || {}).unwrap())
            .with_receipts(ReceiptWorkflow::new(directory.join("workspace.sqlite3")));
        shell.set_authenticated_scope(Some(owner));
        shell.set_online(false);
        let mut harness = Harness::builder()
            .with_size((1130.0, 740.0))
            .with_context_setup(configure_fonts)
            .build_ui_state(render, shell);
        let deadline = Instant::now() + Duration::from_secs(5);
        while harness
            .query_by_label("Đang khôi phục bản nháp cục bộ…")
            .is_some()
        {
            assert!(
                Instant::now() < deadline,
                "offline storage restore did not complete"
            );
            thread::sleep(Duration::from_millis(10));
            harness.run();
        }
        harness
    }

    fn type_field(harness: &mut Harness<'_, Shell>, field: &str, text: &str) {
        harness
            .get_by_role_and_label(Role::TextInput, field)
            .focus();
        harness.run();
        harness.event(Event::Text(text.into()));
        harness.run();
    }

    let directory = tempfile::tempdir().unwrap();
    let mut harness = offline(directory.path());
    harness.get_by_label("Tính năng").click();
    harness.run();
    harness.get_by_label("Phiếu nhập").click();
    harness.run();
    type_field(&mut harness, "Ngày chứng từ", "2024-04-20");
    type_field(&mut harness, "Số lượng, dòng 1", "2.5000");
    harness.get_by_label("Lưu bản nháp cục bộ").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.run();
        if harness.query_by_label("Đã lưu cục bộ · bản 1").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "offline save did not complete");
        thread::sleep(Duration::from_millis(10));
    }
    let draft = harness.state().active_tab().unwrap().draft_id().unwrap();
    drop(harness);

    let harness = offline(directory.path());
    assert_eq!(
        harness.state().active_tab().unwrap().draft_id(),
        Some(draft)
    );
    assert_eq!(
        harness
            .get_by_role_and_label(Role::TextInput, "Ngày chứng từ")
            .value()
            .as_deref(),
        Some("2024-04-20")
    );
    assert_eq!(
        harness
            .get_by_role_and_label(Role::TextInput, "Số lượng, dòng 1")
            .value()
            .as_deref(),
        Some("2.5000")
    );
    assert!(
        harness
            .query_by_label("Cần phiên hiện hành để truy cập máy chủ.")
            .is_some()
    );
}
