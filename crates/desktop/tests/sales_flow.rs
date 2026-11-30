use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use mydmsvn_desktop::{
    app::configure_fonts,
    sales_workflow::SalesWorkflow,
    shell::{Shell, render},
};

#[test]
fn native_sales_configuration_opens_the_sales_editor_and_its_separate_actions() {
    let directory = tempfile::tempdir().unwrap();
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(
            render,
            Shell::default().with_sales(SalesWorkflow::new(
                directory.path().join("workspace.sqlite3"),
            )),
        );
    harness.get_by_label("Tính năng").click();
    harness.run();
    harness.get_by_label("Phiếu bán").click();
    harness.run();
    assert!(
        harness
            .query_by_role_and_label(Role::TextInput, "Ngày bán")
            .is_some()
    );
    assert!(harness.query_by_label("Chọn khách hàng").is_some());
    assert!(harness.query_by_label("Hàng tặng, dòng 1").is_some());
    assert!(harness.query_by_label("Lưu lên máy chủ").is_some());
    assert!(harness.query_by_label("Ghi sổ phiếu bán").is_some());
}

#[test]
fn a_verified_owner_can_restore_local_sales_edits_but_a_different_actor_cannot() {
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    use client_core::drafts::Scope;
    use egui::Event;
    use mydmsvn_desktop::storage::Worker;

    fn offline(directory: &Path, actor: i32) -> Harness<'static, Shell> {
        let owner = Scope::from_verified_context(
            "https://example.test",
            "11111111-2222-4333-8444-555555555555",
            actor,
        )
        .unwrap();
        let mut shell = Shell::with_runner(Worker::start(directory.to_owned(), || {}).unwrap())
            .with_sales(SalesWorkflow::new(directory.join("workspace.sqlite3")));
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
    let mut harness = offline(directory.path(), 35);
    harness.get_by_label("Tính năng").click();
    harness.run();
    harness.get_by_label("Phiếu bán").click();
    harness.run();
    type_field(&mut harness, "Ngày bán", "2024-04-20");
    type_field(&mut harness, "Đơn giá bán, dòng 1", "2.5000");
    harness.get_by_label("Hàng tặng, dòng 1").click();
    harness.run();
    harness.get_by_label("Lưu bản nháp cục bộ").click();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        harness.run();
        if harness.query_by_label("Đã lưu cục bộ · bản 1").is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "offline Sales save did not complete"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let id = harness.state().active_tab().unwrap().draft_id().unwrap();
    drop(harness);

    let owner = offline(directory.path(), 35);
    assert_eq!(owner.state().active_tab().unwrap().draft_id(), Some(id));
    assert_eq!(
        owner
            .get_by_role_and_label(Role::TextInput, "Ngày bán")
            .value()
            .as_deref(),
        Some("2024-04-20")
    );
    assert_eq!(
        owner
            .get_by_role_and_label(Role::TextInput, "Đơn giá bán, dòng 1")
            .value()
            .as_deref(),
        Some("2.5000")
    );
    assert!(
        owner
            .query_by_label("Cần phiên hiện hành để truy cập máy chủ.")
            .is_some()
    );
    drop(owner);
    let other_actor = offline(directory.path(), 36);
    assert!(other_actor.state().active_tab().is_none());
    assert!(
        other_actor
            .query_by_role_and_label(Role::TextInput, "Ngày bán")
            .is_none()
    );
}
