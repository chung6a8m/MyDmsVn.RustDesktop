use std::collections::HashMap;

use client_core::drafts::{DraftLine, LineId};
use egui::{Id, Ui};

use crate::business_grid::{BusinessGrid, Cell, CellCommand, owns_editor};

#[derive(Default)]
pub(crate) struct SampleEntry {
    grid: BusinessGrid,
    confirmed: HashMap<LineId, [String; 2]>,
    error: Option<Cell>,
    pub(crate) confirmations: usize,
    pub(crate) action_count: usize,
}

impl SampleEntry {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        restore_focus: bool,
        rows: &mut [DraftLine],
    ) -> Id {
        for row in rows.iter() {
            self.confirmed
                .entry(row.id)
                .or_insert_with(|| row.cells.clone());
        }
        ui.label("Dữ liệu mẫu trong phiên");
        let action = ui
            .horizontal_wrapped(|ui| {
                let action = ui.button("Chạy thao tác mẫu");
                if action.clicked() {
                    self.action_count += 1;
                }
                ui.label(format!("Số lần chạy: {}", self.action_count));
                action.id
            })
            .inner;
        if self.error.is_some() {
            ui.label("Nhập số lượng với tối đa 4 chữ số thập phân.");
        }
        if let Some(command) = self.grid.show(ui, id, rows, restore_focus) {
            self.apply(command, rows);
            ui.ctx().request_repaint();
        }
        action
    }

    fn apply(&mut self, command: CellCommand, rows: &mut [DraftLine]) {
        let (CellCommand::Confirm(cell) | CellCommand::Cancel(cell)) = command;
        let Some(row) = rows.iter_mut().find(|row| row.id == cell.line) else {
            return;
        };
        let draft = &mut row.cells[cell.column];
        let confirmed = &mut self.confirmed.get_mut(&row.id).expect("rendered line")[cell.column];
        match command {
            CellCommand::Confirm(_) if cell.column == 1 && !crate::app::valid_quantity(draft) => {
                self.error = Some(cell);
                return;
            }
            CellCommand::Confirm(_) => {
                confirmed.clone_from(draft);
                self.confirmations += 1;
                self.grid.advance(rows, cell);
            }
            CellCommand::Cancel(_) => draft.clone_from(confirmed),
        }
        if self.error == Some(cell) {
            self.error = None;
        }
    }
}

pub(crate) fn owns_focus(id: Id, rows: &[DraftLine], focused: Id) -> bool {
    owns_editor(id, rows, focused)
}
