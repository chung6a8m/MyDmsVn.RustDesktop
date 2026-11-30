use egui::{Event, Key, Modifiers, Ui};

use crate::dock::{Dock, Feature, WorkspaceTab};

#[derive(Default)]
pub struct Shell {
    dock: Dock,
}

impl Shell {
    pub fn active_tab(&self) -> Option<&WorkspaceTab> {
        self.dock.active_tab()
    }

    pub fn pane_count(&self) -> usize {
        self.dock.pane_count()
    }
}

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        render(ui, self);
    }
}

pub fn render(ui: &mut Ui, shell: &mut Shell) {
    shell
        .dock
        .sync_keyboard_focus(ui.memory(|memory| memory.focused()));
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
                        shell.dock.close_active();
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
            let features = ui.menu_button("Tính năng", |ui| {
                for feature in Feature::ALL {
                    if ui.button(feature.title()).clicked() {
                        shell.dock.open(feature);
                        ui.close();
                    }
                }
            });
            if focus_menu {
                features.response.request_focus();
            }
            ui.menu_button("Không gian làm việc", |ui| {
                workspace_menu(ui, &mut shell.dock)
            });
        });
    });

    egui::CentralPanel::default().show(ui, |ui| {
        if shell.dock.tabs().next().is_none() {
            ui.label("Mở tài liệu từ menu Tính năng.");
        } else {
            shell.dock.show(ui);
        }
    });
}

fn workspace_menu(ui: &mut Ui, dock: &mut Dock) {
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
    if close.clicked() {
        dock.close_active();
    } else if split.clicked() {
        dock.split_right();
    } else if move_tab.clicked() {
        dock.move_to_next_pane();
    } else if expand.clicked() {
        dock.resize_active_pane(0.1);
    } else if shrink.clicked() {
        dock.resize_active_pane(-0.1);
    } else {
        return;
    }
    ui.close();
}
