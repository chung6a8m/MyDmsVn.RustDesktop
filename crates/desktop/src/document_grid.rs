use client_core::drafts::LineId;
use egui::{Align, EventFilter, Id, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};

use crate::business_grid::{BusinessGrid, Cell, CellCommand};

const ROW_HEIGHT: f32 = 29.0;

#[derive(Clone, Copy)]
pub(crate) enum RowAction {
    Choose(LineId),
    Move(LineId, usize),
    Remove(LineId),
}

#[derive(Default)]
pub(crate) struct DocumentGrid {
    keyboard: BusinessGrid,
    entered: Option<(Cell, String)>,
}

impl DocumentGrid {
    pub(crate) fn focus_new(&mut self, id: LineId) {
        self.keyboard.focus(Cell {
            line: id,
            column: 0,
        });
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        rows: &mut [EditableRow<'_>],
        options: GridOptions<'_>,
    ) -> Option<RowAction> {
        let GridOptions {
            editable,
            picking,
            errors,
            controls,
            unit_label,
            gifts,
        } = options;
        let lines: Vec<_> = rows.iter().map(|line| line.id).collect();
        let (command, focus) = if editable {
            self.keyboard.keyboard(ui, id, &lines, false)
        } else {
            (None, None)
        };
        if let Some(command) = command {
            match command {
                CellCommand::Confirm(cell) => {
                    self.keyboard.advance_lines(&lines, cell);
                    ui.ctx().request_repaint();
                }
                CellCommand::Cancel(cell) => {
                    if let Some((entered_cell, initial)) = &self.entered
                        && *entered_cell == cell
                        && let Some(line) = rows.iter_mut().find(|line| line.id == cell.line)
                    {
                        let value = if cell.column == 0 {
                            &mut *line.quantity
                        } else {
                            &mut *line.unit_value
                        };
                        value.clone_from(initial);
                    }
                }
            }
        }

        let height = (ui.available_height() / 2.0).clamp(92.0, 244.0);
        let mut table = TableBuilder::new(ui)
            .id_salt(id)
            .striped(true)
            .column(Column::initial(35.0))
            .column(Column::remainder().at_least(105.0))
            .column(Column::initial(75.0).at_least(65.0))
            .column(Column::initial(82.0).at_least(70.0))
            .min_scrolled_height(0.0)
            .max_scroll_height(height);
        if gifts {
            table = table.column(Column::auto());
        }
        table = table.column(Column::auto());
        if let Some(focus) = focus
            && let Some(index) = lines.iter().position(|line| *line == focus.line)
        {
            table = table.scroll_to_row(index, None);
        }

        let mut action = None;
        let count = rows.len();
        table
            .header(ROW_HEIGHT, |mut header| {
                for heading in ["Dòng", "Sản phẩm", "Số lượng", unit_label]
                    .into_iter()
                    .chain(gifts.then_some("Hàng tặng"))
                    .chain(["Thứ tự"])
                {
                    header.col(|ui| {
                        ui.strong(heading);
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, count, |mut row| {
                    let index = row.index();
                    let number = index + 1;
                    let line = &mut rows[index];
                    row.col(|ui| {
                        let invalid = errors.iter().any(|error| error.line == line.id);
                        if invalid {
                            ui.colored_label(ui.visuals().error_fg_color, format!("{number} !"));
                        } else {
                            ui.label(number.to_string());
                        }
                    });
                    row.col(|ui| {
                        let label = &line.product_label;
                        let response = ui
                            .add_enabled(picking, egui::Button::new(label).truncate())
                            .accessible_name(format!("Chọn sản phẩm, dòng {number}"));
                        controls.push(response.id);
                        if response.clicked() {
                            action = Some(RowAction::Choose(line.id));
                        }
                    });
                    for (column, label, value) in [
                        (0, "Số lượng", &mut *line.quantity),
                        (1, unit_label, &mut *line.unit_value),
                    ] {
                        row.col(|ui| {
                            let cell = Cell {
                                line: line.id,
                                column,
                            };
                            let before = value.clone();
                            let response = ui
                                .add(
                                    TextEdit::singleline(value)
                                        .id(id.with(cell))
                                        .interactive(editable)
                                        .desired_width(f32::INFINITY)
                                        .event_filter(EventFilter {
                                            tab: true,
                                            escape: true,
                                            horizontal_arrows: true,
                                            vertical_arrows: true,
                                        })
                                        .return_key(None),
                                )
                                .accessible_name(format!("{label}, dòng {number}"));
                            controls.push(response.id);
                            if focus == Some(cell) && !response.has_focus() {
                                response.request_focus();
                                response.scroll_to_me(Some(Align::Center));
                            }
                            if response.gained_focus()
                                || (focus == Some(cell)
                                    && self
                                        .entered
                                        .as_ref()
                                        .is_none_or(|(entered, _)| *entered != cell))
                            {
                                self.entered = Some((cell, before));
                            }
                            if focus.is_none() && response.has_focus() {
                                self.keyboard.select(cell);
                            }
                            if let Some(error) = errors
                                .iter()
                                .find(|error| error.line == line.id && error.column == Some(column))
                            {
                                response.on_hover_text(error.text);
                            }
                        });
                    }
                    if gifts {
                        row.col(|ui| {
                            if let Some(gift) = line.gift.as_deref_mut() {
                                let response = ui
                                    .add_enabled(editable, egui::Checkbox::without_text(gift))
                                    .accessible_name(format!("Hàng tặng, dòng {number}"));
                                controls.push(response.id);
                            }
                        });
                    }
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            let up = ui
                                .add_enabled(editable && index > 0, egui::Button::new("Lên"))
                                .accessible_name(format!("Đưa dòng {number} lên"));
                            let down = ui
                                .add_enabled(
                                    editable && index + 1 < count,
                                    egui::Button::new("Xuống"),
                                )
                                .accessible_name(format!("Đưa dòng {number} xuống"));
                            let remove = ui
                                .add_enabled(editable && count > 1, egui::Button::new("Xóa"))
                                .accessible_name(format!("Xóa dòng {number}"));
                            controls.extend([up.id, down.id, remove.id]);
                            if up.clicked() {
                                action = Some(RowAction::Move(line.id, index - 1));
                            } else if down.clicked() {
                                action = Some(RowAction::Move(line.id, index + 1));
                            } else if remove.clicked() {
                                action = Some(RowAction::Remove(line.id));
                            }
                        });
                    });
                });
            });
        action
    }
}

pub(crate) struct GridOptions<'a> {
    pub(crate) editable: bool,
    pub(crate) picking: bool,
    pub(crate) errors: &'a [GridError],
    pub(crate) unit_label: &'static str,
    pub(crate) gifts: bool,
    pub(crate) controls: &'a mut Vec<Id>,
}

pub(crate) struct EditableRow<'a> {
    pub(crate) id: LineId,
    pub(crate) product_label: String,
    pub(crate) quantity: &'a mut String,
    pub(crate) unit_value: &'a mut String,
    pub(crate) gift: Option<&'a mut bool>,
}

pub(crate) struct GridError {
    pub(crate) line: LineId,
    pub(crate) column: Option<usize>,
    pub(crate) text: &'static str,
}
