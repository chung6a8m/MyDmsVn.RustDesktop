use client_core::{
    drafts::LineId,
    receipt::{ReceiptDraft, ReceiptField, ReceiptInputError},
};
use egui::{Align, EventFilter, Id, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};

use crate::business_grid::{BusinessGrid, Cell, CellCommand};

const ROW_HEIGHT: f32 = 29.0;
const NUMBER_LABELS: [&str; 2] = ["Số lượng", "Đơn giá nhập"];

#[derive(Clone, Copy)]
pub(super) enum RowAction {
    Choose(LineId),
    Move(LineId, usize),
    Remove(LineId),
}

#[derive(Default)]
pub(super) struct ReceiptGrid {
    keyboard: BusinessGrid,
    entered: Option<(Cell, String)>,
}

impl ReceiptGrid {
    pub(super) fn focus_new(&mut self, id: LineId) {
        self.keyboard.focus(Cell {
            line: id,
            column: 0,
        });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        receipt: &mut ReceiptDraft,
        options: GridOptions<'_>,
    ) -> Option<RowAction> {
        let GridOptions {
            editable,
            picking,
            errors,
            controls,
        } = options;
        let lines: Vec<_> = receipt.lines.iter().map(|line| line.id).collect();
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
                        && let Some(line) =
                            receipt.lines.iter_mut().find(|line| line.id == cell.line)
                    {
                        let value = if cell.column == 0 {
                            &mut line.quantity
                        } else {
                            &mut line.unit_cost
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
            .column(Column::auto())
            .min_scrolled_height(0.0)
            .max_scroll_height(height);
        if let Some(focus) = focus
            && let Some(index) = lines.iter().position(|line| *line == focus.line)
        {
            table = table.scroll_to_row(index, None);
        }

        let mut action = None;
        let count = receipt.lines.len();
        table
            .header(ROW_HEIGHT, |mut header| {
                for heading in ["Dòng", "Sản phẩm", "Số lượng", "Đơn giá nhập", "Thứ tự"]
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
                    let line = &mut receipt.lines[index];
                    row.col(|ui| {
                        let invalid = errors.iter().any(|error| error.line == Some(line.id));
                        if invalid {
                            ui.colored_label(ui.visuals().error_fg_color, format!("{number} !"));
                        } else {
                            ui.label(number.to_string());
                        }
                    });
                    row.col(|ui| {
                        let label = line
                            .product
                            .as_ref()
                            .map(|product| product.label.clone())
                            .or_else(|| {
                                line.legacy_product_text
                                    .as_ref()
                                    .map(|legacy| format!("Chọn lại · {legacy}"))
                            })
                            .unwrap_or_else(|| "Chọn sản phẩm".into());
                        let response = ui
                            .add_enabled(picking, egui::Button::new(label).truncate())
                            .accessible_name(format!("Chọn sản phẩm, dòng {number}"));
                        controls.push(response.id);
                        if response.clicked() {
                            action = Some(RowAction::Choose(line.id));
                        }
                    });
                    for (column, label, value) in [
                        (0, NUMBER_LABELS[0], &mut line.quantity),
                        (1, NUMBER_LABELS[1], &mut line.unit_cost),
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
                            let field = if column == 0 {
                                ReceiptField::Quantity
                            } else {
                                ReceiptField::UnitCost
                            };
                            if errors
                                .iter()
                                .any(|error| error.line == Some(line.id) && error.field == field)
                            {
                                response.on_hover_text(super::field_error(field));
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

pub(super) struct GridOptions<'a> {
    pub(super) editable: bool,
    pub(super) picking: bool,
    pub(super) errors: &'a [ReceiptInputError],
    pub(super) controls: &'a mut Vec<Id>,
}
