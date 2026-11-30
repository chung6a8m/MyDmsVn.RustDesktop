use std::time::{Duration, Instant};

use egui::{
    Context, Event, FontData, FontDefinitions, FontFamily, ImeEvent, Key, Modifiers, TextEdit, Ui,
};
use egui_extras::{Column, TableBuilder};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuantityAccepted {
    pub value: String,
    pub at: Duration,
}

pub struct App {
    item: String,
    quantity: String,
    committed: String,
    commit_count: u32,
    quantity_error: bool,
    composing_editor: Option<egui::Id>,
    clock: Box<dyn Fn() -> Duration>,
    effects: Box<dyn FnMut(QuantityAccepted)>,
}

impl Default for App {
    fn default() -> Self {
        let started = Instant::now();
        Self::new(move || started.elapsed(), |_| {})
    }
}

impl App {
    pub fn new(
        clock: impl Fn() -> Duration + 'static,
        effects: impl FnMut(QuantityAccepted) + 'static,
    ) -> Self {
        Self {
            item: String::new(),
            quantity: String::new(),
            committed: String::new(),
            commit_count: 0,
            quantity_error: false,
            composing_editor: None,
            clock: Box::new(clock),
            effects: Box::new(effects),
        }
    }

    pub fn committed_quantity(&self) -> &str {
        &self.committed
    }

    pub fn quantity_buffer(&self) -> &str {
        &self.quantity
    }

    pub fn commit_count(&self) -> u32 {
        self.commit_count
    }

    fn accept_quantity(&mut self) {
        if !valid_quantity(&self.quantity) {
            self.quantity_error = true;
            return;
        }
        self.quantity_error = false;
        self.committed.clone_from(&self.quantity);
        self.commit_count += 1;
        (self.effects)(QuantityAccepted {
            value: self.committed.clone(),
            at: (self.clock)(),
        });
    }
}

pub(crate) fn valid_quantity(quantity: &str) -> bool {
    let digits =
        |value: &str| !value.is_empty() && value.bytes().all(|digit| digit.is_ascii_digit());
    if let Some((whole, fraction)) = quantity.split_once('.') {
        digits(whole) && digits(fraction) && fraction.len() <= 4
    } else {
        digits(quantity)
    }
}

pub fn record_native_startup(renderer_ready: bool) {
    use crate::diagnostics::{self, Event};

    diagnostics::record(Event::Started);
    if renderer_ready {
        diagnostics::record(Event::RendererReady);
    }
}

pub fn configure_fonts(context: &Context) {
    let mut fonts = FontDefinitions::default();
    let name = "Noto Sans".to_owned();
    fonts.font_data.insert(
        name.clone(),
        FontData::from_static(include_bytes!("../assets/NotoSans.ttf")).into(),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, name);
    context.set_fonts(fonts);
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        render(ui, self);
    }
}

pub fn render(ui: &mut Ui, app: &mut App) {
    let focused = ui.memory(|memory| memory.focused());
    if app.composing_editor != focused {
        app.composing_editor = None;
    }
    let block_editor_keys = ui.input(|input| {
        let mut block = app.composing_editor.is_some();
        for event in &input.events {
            match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    app.composing_editor = if text.is_empty() { None } else { focused };
                    block = true;
                }
                Event::Ime(ImeEvent::Commit(_)) => {
                    app.composing_editor = None;
                    block = true;
                }
                _ => {}
            }
        }
        block
    });

    let frame = egui::Frame::central_panel(ui.style());
    let content_size = ui.available_size() - frame.total_margin().sum();
    frame.show(ui, |ui| {
        ui.set_min_size(content_size);
        ui.heading("MyDmsVn");
        ui.label("Nhập liệu mẫu");
        ui.add_space(8.0);

        let quantity_id = ui.make_persistent_id("spike_quantity");
        let escape_from_quantity = ui.memory(|memory| {
            focused == Some(quantity_id)
                || (focused.is_none() && memory.had_focus_last_frame(quantity_id))
        });
        let (mut enter, mut escape) = (false, false);
        if !block_editor_keys {
            ui.input_mut(|input| {
                input.events.retain(|event| match event {
                    Event::Key {
                        key: Key::Enter,
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } if focused == Some(quantity_id) && *modifiers == Modifiers::NONE => {
                        enter |= !repeat;
                        false
                    }
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        modifiers,
                        ..
                    } if escape_from_quantity && *modifiers == Modifiers::NONE => {
                        escape = true;
                        false
                    }
                    _ => true,
                });
            });
        }

        TableBuilder::new(ui)
            .striped(true)
            .column(Column::remainder())
            .column(Column::initial(160.0))
            .header(24.0, |mut header| {
                header.col(|ui| {
                    ui.label("Mặt hàng");
                });
                header.col(|ui| {
                    ui.label("SL");
                });
            })
            .body(|mut body| {
                body.row(32.0, |mut row| {
                    row.col(|ui| {
                        ui.add(TextEdit::singleline(&mut app.item).return_key(None))
                            .accessible_name("Tên mặt hàng");
                    });
                    row.col(|ui| {
                        ui.add(
                            TextEdit::singleline(&mut app.quantity)
                                .id(quantity_id)
                                .return_key(None),
                        )
                        .accessible_name("Số lượng");
                    });
                });
            });

        if escape {
            app.quantity.clone_from(&app.committed);
            app.quantity_error = false;
            ui.ctx().request_repaint();
        } else if enter {
            app.accept_quantity();
        }

        if app.quantity_error {
            ui.label("Nhập số với tối đa 4 chữ số thập phân.");
        }
        let committed = if app.committed.is_empty() {
            "—"
        } else {
            &app.committed
        };
        ui.label(format!("Số lượng đã xác nhận: {committed}"));
    });
}
