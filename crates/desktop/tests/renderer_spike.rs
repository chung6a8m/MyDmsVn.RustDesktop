use std::{cell::RefCell, rc::Rc, time::Duration};

use egui::{Event, ImeEvent, Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};
use mydmsvn_desktop::app::{App, QuantityAccepted, configure_fonts, render};

#[test]
fn docking_accepts_the_same_egui_style() {
    let style = egui::Style::default();
    let dock_style = egui_dock::Style::from_egui(&style);
    let mut dock = egui_dock::DockState::new(vec!["Nhập liệu mẫu"]);
    let _area = egui_dock::DockArea::new(&mut dock).style(dock_style);
}

#[test]
fn keyboard_edits_and_ime_confirmation_share_the_native_view() {
    let accepted = Rc::new(RefCell::new(Vec::new()));
    let effect_log = Rc::clone(&accepted);
    let app = App::new(
        || Duration::from_secs(2),
        move |effect| effect_log.borrow_mut().push(effect),
    );
    let mut harness = Harness::builder()
        .with_size((640.0, 320.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(render, app);
    harness.get_by_label("Tên mặt hàng").click();
    harness.run();
    harness.event(Event::Text("Cà phê".into()));
    harness.run();

    harness.key_press(Key::Tab);
    harness.run();
    assert!(harness.get_by_label("Số lượng").is_focused());
    harness.event(Event::Text("1.2500".into()));
    harness.run();
    harness.key_down(Key::Enter);
    harness.run();
    harness.key_down(Key::Enter);
    harness.run();
    harness.key_up(Key::Enter);
    harness.run();
    assert_eq!(harness.state().committed_quantity(), "1.2500");
    assert_eq!(harness.state().commit_count(), 1);

    harness.key_press_modifiers(Modifiers::ALT, Key::Enter);
    harness.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    harness.run();
    assert_eq!(harness.state().commit_count(), 1);

    harness.get_by_label("Số lượng").click();
    harness.event(Event::Text("9".into()));
    harness.run();
    harness.key_press(Key::Escape);
    harness.run();
    assert_eq!(harness.state().quantity_buffer(), "1.2500");

    harness.get_by_label("Số lượng").click();
    harness.run();
    harness.event(Event::Ime(ImeEvent::Preedit {
        text: "2".into(),
        active_range_chars: None,
    }));
    harness.key_press(Key::Enter);
    harness.run();
    assert_eq!(harness.state().commit_count(), 1);
    harness.event(Event::Ime(ImeEvent::Commit("2".into())));
    harness.key_press(Key::Enter);
    harness.run();
    assert_eq!(harness.state().commit_count(), 1);
    assert_eq!(
        &*accepted.borrow(),
        &[QuantityAccepted {
            value: "1.2500".into(),
            at: Duration::from_secs(2)
        }]
    );
}

#[test]
fn leaving_an_editor_drops_abandoned_composition() {
    let mut harness = Harness::builder()
        .with_size((640.0, 320.0))
        .with_context_setup(configure_fonts)
        .build_ui_state(render, App::default());
    harness.get_by_label("Tên mặt hàng").click();
    harness.run();
    harness.event(Event::Ime(ImeEvent::Preedit {
        text: "ệ".into(),
        active_range_chars: None,
    }));
    harness.run();

    harness.get_by_label("Số lượng").click();
    harness.run();
    harness.event(Event::Text("2.5".into()));
    harness.key_press(Key::Enter);
    harness.run();
    assert_eq!(harness.state().committed_quantity(), "2.5");
}

#[cfg(windows)]
#[test]
fn snapshot_on_d3d12_software_adapter() {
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
        eprintln!("Snapshot adapter: {:?}", adapter.get_info());
        Ok(adapter.clone())
    }));
    let mut harness = Harness::builder()
        .with_size((640.0, 320.0))
        .with_pixels_per_point(1.0)
        .with_theme(egui::Theme::Light)
        .with_context_setup(configure_fonts)
        .wgpu_setup(WgpuSetup::CreateNew(setup))
        .build_ui_state(render, App::default());
    harness.get_by_label("Tên mặt hàng").click();
    harness.run();
    harness.event(Event::Text("Cà phê sữa".into()));
    harness.run();
    harness.snapshot_options(
        "renderer-spike",
        &SnapshotOptions::new().threshold(0.0).max_failed_pixels(0),
    );
}
