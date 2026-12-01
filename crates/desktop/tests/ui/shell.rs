use egui::{Event, ImeEvent, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use mydmsvn_desktop::{
    app::configure_fonts,
    dock::Feature,
    shell::{Shell, render},
};

fn harness() -> Harness<'static, Shell> {
    Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(render, Shell::default())
}

fn open(harness: &mut Harness<'_, Shell>, menu_label: &str) {
    harness.get_by_label("Tính năng").click();
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, menu_label)
        .click();
    harness.run();
}

fn key(harness: &mut Harness<'_, Shell>, key: Key) {
    harness.key_press(key);
    harness.run();
}

fn text(harness: &mut Harness<'_, Shell>, value: &str) {
    harness.event(Event::Text(value.into()));
    harness.run();
}

fn workspace_command(harness: &mut Harness<'_, Shell>, command: &str) {
    harness.get_by_label("Không gian làm việc").click();
    harness.run();
    harness.get_by_label(command).click();
    harness.run();
}

#[test]
fn menu_opens_a_feature_and_focus_returns_to_its_last_cell() {
    let mut harness = harness();
    open(&mut harness, "Phiếu nhập");
    assert_eq!(
        harness.state().active_tab().unwrap().feature(),
        Feature::Receipt
    );
    assert!(harness.get_by_label("Tên mặt hàng, dòng 1").is_focused());

    text(&mut harness, "Cà phê");
    key(&mut harness, Key::Tab);
    assert!(harness.get_by_label("Số lượng, dòng 1").is_focused());
    text(&mut harness, "2.5000");

    open(&mut harness, "Danh mục hàng hóa");
    assert_eq!(
        harness.state().active_tab().unwrap().feature(),
        Feature::Products
    );
    harness.key_press_modifiers(Modifiers::CTRL, Key::Tab);
    harness.run();
    assert_eq!(
        harness.state().active_tab().unwrap().feature(),
        Feature::Receipt
    );
    assert!(harness.get_by_label("Số lượng, dòng 1").is_focused());
    assert_eq!(
        harness.get_by_label("Số lượng, dòng 1").value().as_deref(),
        Some("2.5000")
    );
    harness.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    harness.run();
    assert_eq!(
        harness
            .get_by_label("Tên mặt hàng, dòng 1")
            .value()
            .as_deref(),
        Some("Cà phê")
    );
}

#[test]
fn duplicate_titles_have_distinct_instances_and_close_the_active_tab() {
    let mut harness = harness();
    open(&mut harness, "Phiếu nhập");
    let first = harness.state().active_tab().unwrap().id();
    text(&mut harness, "Bản một");
    open(&mut harness, "Phiếu nhập");
    let second = harness.state().active_tab().unwrap().id();
    assert_ne!(first, second);
    text(&mut harness, "Bản hai");
    assert_eq!(
        harness
            .get_all_by_role_and_label(Role::Tab, "Phiếu nhập")
            .count(),
        2
    );

    harness.key_press_modifiers(Modifiers::CTRL, Key::Tab);
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), first);
    assert_eq!(
        harness
            .get_by_label("Tên mặt hàng, dòng 1")
            .value()
            .as_deref(),
        Some("Bản một")
    );

    harness.key_press_modifiers(Modifiers::CTRL, Key::W);
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), second);
    assert_eq!(
        harness
            .get_by_label("Tên mặt hàng, dòng 1")
            .value()
            .as_deref(),
        Some("Bản hai")
    );
}

#[test]
fn split_resize_and_move_preserve_the_active_instance_and_edit() {
    // egui_dock does not name its pointer splitter. The resize menu provides named controls.
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .with_accessibility_check(false)
        .build_ui_state(render, Shell::default());
    open(&mut harness, "Danh mục hàng hóa");
    open(&mut harness, "Phiếu nhập");
    let receipt = harness.state().active_tab().unwrap().id();
    key(&mut harness, Key::Tab);
    text(&mut harness, "3.75");

    workspace_command(&mut harness, "Tách sang phải");
    assert_eq!(harness.state().pane_count(), 2);
    assert_eq!(harness.state().active_tab().unwrap().id(), receipt);
    let field = harness.get_by_label("Số lượng, dòng 1");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some("3.75"));
    let before = field.rect().center().x;

    workspace_command(&mut harness, "Mở rộng vùng đang chọn");
    assert_eq!(harness.state().active_tab().unwrap().id(), receipt);
    let field = harness.get_by_label("Số lượng, dòng 1");
    assert!(field.rect().center().x < before);
    assert!(field.is_focused());

    workspace_command(&mut harness, "Chuyển sang vùng kế tiếp");
    assert_eq!(harness.state().pane_count(), 1);
    assert_eq!(harness.state().active_tab().unwrap().id(), receipt);
    let field = harness.get_by_label("Số lượng, dòng 1");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some("3.75"));
}

#[test]
fn enter_during_ime_cannot_confirm_the_cell_or_window_action() {
    let mut harness = harness();
    open(&mut harness, "Phiếu nhập");
    key(&mut harness, Key::Tab);
    text(&mut harness, "12.5");
    harness.event(Event::Ime(ImeEvent::Preedit {
        text: "0".into(),
        active_range_chars: None,
    }));
    key(&mut harness, Key::Enter);
    assert_eq!(
        harness.state().active_tab().unwrap().sample_confirmations(),
        0
    );
    harness.input_mut().events.extend([
        Event::Ime(ImeEvent::Commit("0".into())),
        Event::Key {
            key: Key::Enter,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
            physical_key: None,
        },
    ]);
    harness.key_up(Key::Enter);
    harness.run();
    assert_eq!(
        harness.state().active_tab().unwrap().sample_confirmations(),
        0
    );
    assert_eq!(
        harness.state().active_tab().unwrap().window_action_count(),
        0
    );

    key(&mut harness, Key::Enter);
    assert_eq!(
        harness.state().active_tab().unwrap().sample_confirmations(),
        1
    );
    assert_eq!(
        harness.state().active_tab().unwrap().window_action_count(),
        0
    );
    assert!(harness.get_by_label("Tên mặt hàng, dòng 2").is_focused());
    text(&mut harness, "Hủy");
    key(&mut harness, Key::Escape);
    assert_eq!(
        harness
            .get_by_label("Tên mặt hàng, dòng 2")
            .value()
            .as_deref(),
        Some("")
    );
}

#[test]
fn keyboard_alone_opens_a_feature_from_the_menu() {
    let mut harness = harness();
    key(&mut harness, Key::F6);
    assert!(harness.get_by_label("Tính năng").is_focused());
    key(&mut harness, Key::Enter);
    key(&mut harness, Key::Tab);
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Danh mục hàng hóa")
            .is_focused()
    );
    key(&mut harness, Key::Enter);
    assert_eq!(
        harness.state().active_tab().unwrap().feature(),
        Feature::Products
    );
}

#[test]
fn keyboard_scrolls_to_editors_beyond_the_visible_rows() {
    let mut harness = harness();
    open(&mut harness, "Phiếu nhập");
    for _ in 0..40 {
        key(&mut harness, Key::Tab);
    }
    assert!(harness.get_by_label("Tên mặt hàng, dòng 21").is_focused());
    text(&mut harness, "Đường");
    key(&mut harness, Key::Tab);
    assert!(harness.get_by_label("Số lượng, dòng 21").is_focused());
    assert_eq!(
        harness
            .get_by_label("Tên mặt hàng, dòng 21")
            .value()
            .as_deref(),
        Some("Đường")
    );
}

#[cfg(windows)]
#[test]
fn shell_snapshot_on_d3d12_software_adapter() {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew, wgpu};
    use egui_kittest::SnapshotOptions;
    use std::sync::Arc;

    let mut setup = WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::DX12;
    setup.native_adapter_selector = Some(Arc::new(|adapters, _| {
        let adapter = adapters
            .iter()
            .find(|adapter| adapter.get_info().device_type == wgpu::DeviceType::Cpu)
            .ok_or_else(|| "D3D12 software adapter required for the Windows snapshot".to_owned())?;
        eprintln!("Shell snapshot adapter: {:?}", adapter.get_info());
        Ok(adapter.clone())
    }));
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_pixels_per_point(1.0)
        .with_theme(egui::Theme::Light)
        .with_context_setup(configure_fonts)
        .wgpu_setup(WgpuSetup::CreateNew(setup))
        .build_ui_state(render, Shell::default());
    open(&mut harness, "Danh mục hàng hóa");
    open(&mut harness, "Phiếu nhập");
    text(&mut harness, "Cà phê sữa");
    key(&mut harness, Key::Tab);
    text(&mut harness, "12.3750");
    harness.snapshot_options(
        "workspace-shell",
        &SnapshotOptions::new().threshold(0.0).max_failed_pixels(0),
    );
}

#[test]
fn dragging_the_splitter_keeps_the_receipt_editor_focused() {
    // egui_dock's splitter is located by role. Named keyboard controls are exercised separately.
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .with_accessibility_check(false)
        .build_ui_state(render, Shell::default());
    open(&mut harness, "Danh mục hàng hóa");
    open(&mut harness, "Phiếu nhập");
    key(&mut harness, Key::Tab);
    text(&mut harness, "3.75");
    workspace_command(&mut harness, "Tách sang phải");

    let start = harness.get_by_role(Role::Splitter).rect().center();
    let end = start - egui::vec2(80.0, 0.0);
    harness.hover_at(start);
    harness.run();
    harness.drag_at(start);
    harness.run();
    harness.hover_at(end);
    harness.run();
    harness.drop_at(end);
    harness.run();

    assert!(harness.get_by_role(Role::Splitter).rect().center().x < start.x - 50.0);
    let field = harness.get_by_label("Số lượng, dòng 1");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some("3.75"));
}

#[test]
fn dragging_a_tab_to_another_pane_keeps_its_edit_and_identity() {
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .with_accessibility_check(false)
        .build_ui_state(render, Shell::default());
    open(&mut harness, "Danh mục hàng hóa");
    open(&mut harness, "Phiếu nhập");
    let receipt = harness.state().active_tab().unwrap().id();
    text(&mut harness, "Trà");
    workspace_command(&mut harness, "Tách sang phải");

    let start = harness
        .get_by_role_and_label(Role::Tab, "Phiếu nhập")
        .rect()
        .center();
    let end = harness
        .get_by_role_and_label(Role::Tab, "Danh mục hàng hóa")
        .rect()
        .center();
    harness.hover_at(start);
    harness.run();
    harness.drag_at(start);
    harness.run();
    harness.hover_at(start - egui::vec2(20.0, 0.0));
    harness.step();
    harness.hover_at(end);
    harness.step();
    harness.drop_at(end);
    harness.run();

    assert_eq!(harness.state().pane_count(), 1);
    assert_eq!(harness.state().active_tab().unwrap().id(), receipt);
    let field = harness.get_by_label("Tên mặt hàng, dòng 1");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some("Trà"));
}

#[test]
fn composing_cell_retains_focus_when_tab_is_pressed() {
    let mut harness = harness();
    open(&mut harness, "Phiếu nhập");
    text(&mut harness, "Cà phê");
    harness.event(Event::Ime(ImeEvent::Preedit {
        text: " sư".into(),
        active_range_chars: None,
    }));
    harness.run();
    key(&mut harness, Key::Tab);
    assert!(harness.get_by_label("Tên mặt hàng, dòng 1").is_focused());
}

#[test]
fn escape_during_composition_preserves_the_existing_draft() {
    let mut harness = harness();
    open(&mut harness, "Phiếu nhập");
    text(&mut harness, "Cà phê");
    harness.event(Event::Ime(ImeEvent::Preedit {
        text: " sư".into(),
        active_range_chars: None,
    }));
    harness.run();
    key(&mut harness, Key::Escape);
    harness.event(Event::Ime(ImeEvent::Preedit {
        text: String::new(),
        active_range_chars: None,
    }));
    harness.run();
    let field = harness.get_by_label("Tên mặt hàng, dòng 1");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some("Cà phê"));
}

#[test]
fn closing_by_keyboard_targets_the_pane_with_the_focused_editor() {
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .with_accessibility_check(false)
        .build_ui_state(render, Shell::default());
    open(&mut harness, "Phiếu nhập");
    let left = harness.state().active_tab().unwrap().id();
    text(&mut harness, "Gạo");
    open(&mut harness, "Phiếu nhập");
    let right = harness.state().active_tab().unwrap().id();
    text(&mut harness, "Chè");
    workspace_command(&mut harness, "Tách sang phải");
    assert_eq!(harness.state().active_tab().unwrap().id(), right);

    harness
        .get_all_by_label("Tên mặt hàng, dòng 1")
        .min_by(|a, b| a.rect().center().x.total_cmp(&b.rect().center().x))
        .unwrap()
        .focus();
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), left);
    harness.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::W);
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), right);
    assert_eq!(
        harness
            .get_by_label("Tên mặt hàng, dòng 1")
            .value()
            .as_deref(),
        Some("Chè")
    );
}

#[test]
fn closing_by_keyboard_targets_the_pane_with_a_focused_document_action() {
    let mut harness = Harness::builder()
        .with_size((960.0, 600.0))
        .with_context_setup(configure_fonts)
        .with_accessibility_check(false)
        .build_ui_state(render, Shell::default());
    open(&mut harness, "Phiếu nhập");
    let receipt = harness.state().active_tab().unwrap().id();
    open(&mut harness, "Danh mục hàng hóa");
    let products = harness.state().active_tab().unwrap().id();
    workspace_command(&mut harness, "Tách sang phải");

    harness.get_by_label("Chạy thao tác mẫu").focus();
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), receipt);
    key(&mut harness, Key::Enter);
    assert_eq!(
        harness.state().active_tab().unwrap().window_action_count(),
        1
    );
    harness.key_press_modifiers(Modifiers::CTRL, Key::W);
    harness.run();
    assert_eq!(harness.state().active_tab().unwrap().id(), products);
}
