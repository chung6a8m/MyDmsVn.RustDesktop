use api_client::transport::RequestFailure;
use client_core::{
    products::{ProductQueries, ProductQueryTicket, ProductViewKey},
    receipt::ReceiptReference,
};
use egui::{Button, Id, TextEdit, Ui};
use tokio::sync::oneshot;

use crate::network_admission::MAX_TAB_READS;

use crate::receipt_ui::{BUSY, read_status};

pub(crate) type LookupReply = oneshot::Sender<Result<Vec<ReceiptReference>, RequestFailure>>;

struct ReferenceQuery {
    ticket: ProductQueryTicket,
    reply: oneshot::Receiver<Result<Vec<ReceiptReference>, RequestFailure>>,
}

#[derive(Default)]
pub(crate) struct TextPicker {
    query: String,
    results: Option<Vec<ReceiptReference>>,
    queries: ProductQueries,
    pending: Vec<ReferenceQuery>,
    started: bool,
    status: Option<&'static str>,
    controls: Vec<Id>,
}

impl TextPicker {
    pub(crate) fn owns_focus(&self, id: Id) -> bool {
        self.controls.contains(&id)
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        view: Option<&ProductViewKey>,
        submit: impl Fn(String, LookupReply) -> bool,
    ) -> Option<ReceiptReference> {
        self.controls.clear();
        let Some(view) = view else {
            ui.label("Cần phiên hiện hành để tra cứu.");
            return None;
        };
        self.poll(view);
        if !self.started {
            self.started = true;
            self.search(view, &submit);
        }
        ui.horizontal_wrapped(|ui| {
            let search = ui
                .add(
                    TextEdit::singleline(&mut self.query)
                        .id(id.with("search"))
                        .hint_text("Mã hoặc tên"),
                )
                .accessible_name("Tìm mục tham chiếu");
            self.controls.push(search.id);
            if search.changed() {
                self.queries.invalidate();
                self.results = None;
            }
            let button = ui.add_enabled(self.pending.len() < MAX_TAB_READS, Button::new("Tra cứu"));
            self.controls.push(button.id);
            if button.clicked() {
                self.search(view, &submit);
            }
        });
        if let Some(status) = self.status {
            ui.label(status);
        }
        if !self.pending.is_empty() {
            ui.label("Đang tra cứu…");
        }
        let options = self.results.as_ref()?;
        if options.is_empty() {
            ui.label("Không tìm thấy mục phù hợp.");
        }
        egui::ScrollArea::vertical()
            .max_height(215.0)
            .show(ui, |ui| {
                let mut choice = None;
                for reference in options {
                    let response = ui
                        .push_id(reference.id, |ui| {
                            ui.button(&reference.label).accessible_name(format!(
                                "Chọn {} · ID {}",
                                reference.label, reference.id
                            ))
                        })
                        .inner;
                    self.controls.push(response.id);
                    if response.clicked() {
                        choice = Some(reference.clone());
                    }
                }
                choice
            })
            .inner
    }

    fn search(&mut self, view: &ProductViewKey, submit: &impl Fn(String, LookupReply) -> bool) {
        if self.query.encode_utf16().count() > 256 || self.query.contains('\0') {
            self.status = Some("Kiểm tra từ khóa tra cứu.");
            return;
        }
        let (request, reply) = oneshot::channel();
        if self.pending.len() >= MAX_TAB_READS || !submit(self.query.clone(), request) {
            self.status = Some(BUSY);
            return;
        }
        self.results = None;
        self.status = None;
        self.pending.push(ReferenceQuery {
            ticket: self.queries.begin(view.clone()),
            reply,
        });
    }

    fn poll(&mut self, view: &ProductViewKey) {
        let queries = &self.queries;
        let mut newest = None;
        self.pending.retain_mut(|pending| {
            let outcome = match pending.reply.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(oneshot::error::TryRecvError::Empty) => return true,
                Err(oneshot::error::TryRecvError::Closed) => None,
            };
            if queries.accepts(&pending.ticket, view) {
                newest = Some(outcome);
            }
            false
        });
        if let Some(outcome) = newest {
            match outcome {
                Some(Ok(rows)) => self.results = Some(rows),
                Some(Err(error)) => self.status = Some(read_status(error.error)),
                None => self.status = Some("Không nhận được kết quả tra cứu."),
            }
        }
    }
}
