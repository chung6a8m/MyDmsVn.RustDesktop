use egui::{Id, Ui};

use crate::business_grid::{BusinessGrid, Cell, CellCommand, GridRow, LineId, owns_editor};

pub(crate) struct SampleEntry {
    grid: BusinessGrid,
    rows: Vec<GridRow>,
    confirmed: Vec<[String; 2]>,
    error: Option<Cell>,
    pub(crate) confirmations: usize,
    pub(crate) action_count: usize,
}

impl Default for SampleEntry {
    fn default() -> Self {
        let rows: Vec<_> = (1..=32)
            .map(|id| GridRow {
                id: LineId(id),
                draft: Default::default(),
            })
            .collect();
        let confirmed = vec![Default::default(); rows.len()];
        Self {
            grid: BusinessGrid::default(),
            rows,
            confirmed,
            error: None,
            confirmations: 0,
            action_count: 0,
        }
    }
}

impl SampleEntry {
    pub(crate) fn owns_focus(&self, id: Id, focused: Id) -> bool {
        owns_editor(id, &self.rows, focused)
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, id: Id, restore_focus: bool) -> Id {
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
        if let Some(command) = self.grid.show(ui, id, &mut self.rows, restore_focus) {
            self.apply(command);
            ui.ctx().request_repaint();
        }
        action
    }

    fn apply(&mut self, command: CellCommand) {
        let (CellCommand::Confirm(cell) | CellCommand::Cancel(cell)) = command;
        let Some(index) = self.rows.iter().position(|row| row.id == cell.line) else {
            return;
        };
        let draft = &mut self.rows[index].draft[cell.column];
        let confirmed = &mut self.confirmed[index][cell.column];
        match command {
            CellCommand::Confirm(_) if cell.column == 1 && !crate::app::valid_quantity(draft) => {
                self.error = Some(cell);
                return;
            }
            CellCommand::Confirm(_) => {
                confirmed.clone_from(draft);
                self.confirmations += 1;
                self.grid.advance(&self.rows, cell);
            }
            CellCommand::Cancel(_) => draft.clone_from(confirmed),
        }
        if self.error == Some(cell) {
            self.error = None;
        }
    }
}
