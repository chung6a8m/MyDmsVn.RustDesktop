use egui::{Align, Event, EventFilter, FocusDirection, Id, ImeEvent, Key, Modifiers, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};

const ROW_HEIGHT: f32 = 28.0;
const COLUMN_LABELS: [&str; 2] = ["Tên mặt hàng", "Số lượng"];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct LineId(pub(crate) u64);

pub(crate) struct GridRow {
    pub(crate) id: LineId,
    pub(crate) draft: [String; 2],
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Cell {
    pub(crate) line: LineId,
    pub(crate) column: usize,
}

#[derive(Clone, Copy)]
pub(crate) enum CellCommand {
    Confirm(Cell),
    Cancel(Cell),
}

#[derive(Default)]
pub(crate) struct BusinessGrid {
    selected: Option<Cell>,
    composing: Option<Cell>,
    focus_pending: bool,
}

impl BusinessGrid {
    pub(crate) fn advance(&mut self, rows: &[GridRow], from: Cell) {
        if let Some(cell) = adjacent(rows, from, false) {
            self.selected = Some(cell);
            self.focus_pending = true;
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        rows: &mut [GridRow],
        restore_focus: bool,
    ) -> Option<CellCommand> {
        let Some(first) = rows.first() else {
            self.selected = None;
            self.composing = None;
            ui.label("Không có dòng.");
            return None;
        };
        if !self
            .selected
            .is_some_and(|cell| row_index(rows, cell).is_some())
        {
            self.selected = Some(Cell {
                line: first.id,
                column: 0,
            });
        }
        let selected = self.selected.expect("a nonempty grid has a selected cell");
        let focused = ui.memory(|memory| memory.focused());
        let is_focused = focused == Some(id.with(selected));
        let was_escape_target =
            focused.is_none() && ui.memory(|memory| memory.had_focus_last_frame(id.with(selected)));
        if !is_focused && !was_escape_target {
            self.composing = None;
        }

        let mut command = None;
        let mut leave_grid = None;
        if is_focused || was_escape_target {
            ui.input_mut(|input| {
                let mut ime_frame = self.composing.is_some();
                for event in &input.events {
                    match event {
                        Event::Ime(ImeEvent::Preedit { text, .. }) => {
                            self.composing = (!text.is_empty()).then_some(selected);
                            ime_frame = true;
                        }
                        Event::Ime(ImeEvent::Commit(_)) => {
                            self.composing = None;
                            ime_frame = true;
                        }
                        _ => {}
                    }
                }
                input.events.retain(|event| {
                    let Event::Key {
                        key,
                        modifiers,
                        pressed: true,
                        repeat,
                        ..
                    } = event
                    else {
                        return true;
                    };
                    match (*key, *modifiers) {
                        (Key::Enter, Modifiers::NONE) if is_focused => {
                            if !ime_frame && !repeat {
                                command = Some(CellCommand::Confirm(selected));
                            }
                            false
                        }
                        (Key::Escape, Modifiers::NONE) => {
                            if !ime_frame {
                                command = Some(CellCommand::Cancel(selected));
                                self.focus_pending = true;
                            }
                            false
                        }
                        (Key::Tab, Modifiers::NONE | Modifiers::SHIFT) if is_focused => {
                            if !ime_frame {
                                if let Some(next) = adjacent(rows, selected, modifiers.shift) {
                                    self.selected = Some(next);
                                    self.focus_pending = true;
                                } else {
                                    leave_grid = Some(if modifiers.shift {
                                        FocusDirection::Previous
                                    } else {
                                        FocusDirection::Next
                                    });
                                }
                            }
                            false
                        }
                        _ => true,
                    }
                });
            });
        }

        if let Some(direction) = leave_grid {
            ui.memory_mut(|memory| memory.move_focus(direction));
        }
        let pending = std::mem::take(&mut self.focus_pending);
        let request_focus = restore_focus || pending;
        let requested_cell = self.selected.filter(|_| request_focus);
        let widths = (ui.available_width() * 0.33).clamp(70.0, 160.0);
        let mut table = TableBuilder::new(ui)
            .id_salt(id)
            .striped(true)
            .column(Column::remainder().at_least(95.0))
            .column(Column::initial(widths).at_least(65.0))
            .min_scrolled_height(0.0);
        if request_focus && let Some(row) = self.selected.and_then(|cell| row_index(rows, cell)) {
            table = table.scroll_to_row(row, None);
        }
        table
            .header(ROW_HEIGHT, |mut header| {
                for label in COLUMN_LABELS {
                    header.col(|ui| {
                        ui.strong(label);
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                    let index = row.index();
                    let data = &mut rows[index];
                    for (column, label) in COLUMN_LABELS.iter().enumerate() {
                        let cell = Cell {
                            line: data.id,
                            column,
                        };
                        row.col(|ui| {
                            let response = ui
                                .add(
                                    TextEdit::singleline(&mut data.draft[column])
                                        .id(id.with(cell))
                                        .desired_width(f32::INFINITY)
                                        // egui's focus pass runs before the grid reads IME events.
                                        .event_filter(EventFilter {
                                            tab: true,
                                            escape: true,
                                            horizontal_arrows: true,
                                            vertical_arrows: true,
                                        })
                                        .return_key(None),
                                )
                                .accessible_name(format!("{label}, dòng {}", index + 1));
                            if requested_cell == Some(cell) {
                                if !response.has_focus() {
                                    response.request_focus();
                                }
                                response.scroll_to_me(Some(Align::Center));
                                ui.ctx().request_repaint();
                            }
                            if requested_cell.is_none() && response.has_focus() {
                                self.selected = Some(cell);
                            }
                        });
                    }
                });
            });
        command
    }
}

pub(crate) fn owns_editor(id: Id, rows: &[GridRow], focused: Id) -> bool {
    rows.iter().any(|row| {
        (0..COLUMN_LABELS.len()).any(|column| {
            focused
                == id.with(Cell {
                    line: row.id,
                    column,
                })
        })
    })
}

fn row_index(rows: &[GridRow], cell: Cell) -> Option<usize> {
    rows.iter().position(|row| row.id == cell.line)
}

fn adjacent(rows: &[GridRow], cell: Cell, backwards: bool) -> Option<Cell> {
    let count = COLUMN_LABELS.len();
    let current = row_index(rows, cell)? * count + cell.column;
    let next = if backwards {
        current.checked_sub(1)?
    } else {
        current + 1
    };
    Some(Cell {
        line: rows.get(next / count)?.id,
        column: next % count,
    })
}
