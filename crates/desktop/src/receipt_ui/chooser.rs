use api_client::transport::RequestFailure;
use client_core::{
    drafts::LineId,
    products::{ProductQueries, ProductQueryTicket, ProductViewKey},
    receipt::ReceiptReference,
};
use egui::{Button, Id, TextEdit, Ui};
use tokio::sync::oneshot;

use crate::network_admission::MAX_TAB_READS;

use super::{BUSY, ReceiptServices, References, Request, read_status};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Pick {
    Warehouse,
    Employee,
    Product(LineId),
}

struct ReferenceQuery {
    ticket: ProductQueryTicket,
    reply: oneshot::Receiver<Result<Vec<ReceiptReference>, RequestFailure>>,
}

#[derive(Default)]
pub(super) struct TextPicker {
    query: String,
    results: Option<Vec<ReceiptReference>>,
    queries: ProductQueries,
    pending: Vec<ReferenceQuery>,
    started: bool,
    status: Option<&'static str>,
    controls: Vec<Id>,
}

impl TextPicker {
    pub(super) fn owns_focus(&self, id: Id) -> bool {
        self.controls.contains(&id)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id: Id,
        services: Option<&ReceiptServices<'_>>,
        kind: References,
    ) -> Option<ReceiptReference> {
        self.controls.clear();
        let Some(services) = services else {
            ui.label("Cần phiên hiện hành để tra cứu.");
            return None;
        };
        self.poll(&services.view);
        if !self.started {
            self.started = true;
            self.search(services, kind);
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
                self.search(services, kind);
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

    fn search(&mut self, services: &ReceiptServices<'_>, kind: References) {
        if self.query.encode_utf16().count() > 256 || self.query.contains('\0') {
            self.status = Some("Kiểm tra từ khóa tra cứu.");
            return;
        }
        let (request, reply) = oneshot::channel();
        if self.pending.len() >= MAX_TAB_READS
            || !services
                .port
                .submit(Request::References(kind, self.query.clone(), request))
        {
            self.status = Some(BUSY);
            return;
        }
        self.results = None;
        self.status = None;
        self.pending.push(ReferenceQuery {
            ticket: self.queries.begin(services.view.clone()),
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
