use std::{cell::RefCell, collections::VecDeque};

use client_core::{
    drafts::{Draft, Scope},
    receipt::ReceiptServerLine,
    workspace::{Message, Workspace},
};
use egui::{Event, Key, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};

use super::{io::Port, *};

#[derive(Default)]
struct FakePort(RefCell<VecDeque<Request>>);

impl Port for FakePort {
    fn submit(&self, request: Request) -> bool {
        self.0.borrow_mut().push_back(request);
        true
    }
}

impl FakePort {
    fn take(&self) -> Request {
        self.0
            .borrow_mut()
            .pop_front()
            .expect("expected renderer request")
    }

    fn grant(&self, read: bool, write: bool, post: bool) {
        let Request::Permissions(reply) = self.take() else {
            panic!("expected receipt capabilities");
        };
        assert!(
            reply
                .send(Ok(ReceiptCapabilities { read, write, post }))
                .is_ok()
        );
    }

    fn empty(&self) -> bool {
        self.0.borrow().is_empty()
    }
}

struct State {
    ui: ReceiptUi,
    receipt: ReceiptDraft,
    stored: Option<StoredDraft>,
    view: Option<ProductViewKey>,
    port: FakePort,
}

fn harness(receipt: ReceiptDraft, stored: Option<StoredDraft>) -> Harness<'static, State> {
    let scope = Scope::from_verified_context(
        "https://example.test",
        "11111111-2222-4333-8444-555555555555",
        11,
    )
    .unwrap();
    let mut workspace = Workspace::default();
    workspace.update(Message::Session(Some(scope)));
    let (tab, _) = workspace.new_receipt_document();
    let view = ProductViewKey {
        workspace: workspace.context().unwrap(),
        tab,
        auth_generation: 1,
    };
    Harness::builder()
        .with_size((1130.0, 740.0))
        .with_context_setup(crate::app::configure_fonts)
        .build_ui_state(
            |ui, state| {
                let services = state.view.clone().map(|view| ReceiptServices {
                    view,
                    fence_clear: true,
                    catalog: None,
                    port: &state.port,
                });
                state.ui.show(
                    ui,
                    Id::unique("receipt-under-test"),
                    false,
                    ReceiptEditorInput {
                        receipt: &mut state.receipt,
                        stored: state.stored.as_ref(),
                        services: services.as_ref(),
                    },
                );
            },
            State {
                ui: ReceiptUi::default(),
                receipt,
                stored,
                view: Some(view),
                port: FakePort::default(),
            },
        )
}

fn click(harness: &mut Harness<'_, State>, label: &str) {
    harness.get_by_label(label).click();
    harness.run();
}

fn text(harness: &mut Harness<'_, State>, text: &str) {
    harness.event(Event::Text(text.into()));
    harness.run();
}

fn stored(model: &ReceiptDraft, revision: u64) -> StoredDraft {
    let mut draft = Draft::receipt();
    draft.body = DraftBody::Receipt(Box::new(model.clone()));
    StoredDraft { draft, revision }
}

fn reference(id: i32, label: &str) -> ReceiptReference {
    ReceiptReference {
        id,
        label: label.into(),
    }
}

fn valid_receipt() -> ReceiptDraft {
    let mut receipt = ReceiptDraft::default();
    receipt.receipt_date = "2024-04-20".into();
    receipt.warehouse = Some(reference(8, "Kho A"));
    receipt.employee = Some(reference(9, "Nguyễn Thị C"));
    receipt.lines[0].product = Some(reference(42, "Cà phê"));
    receipt.lines[0].quantity = "2.0000".into();
    receipt.lines[0].unit_cost = "3.2500".into();
    receipt
}

fn synced_receipt() -> ReceiptDraft {
    let mut receipt = valid_receipt();
    let submission = receipt.validate_submission().unwrap();
    receipt.set_server_baseline(Some(ReceiptServerBaseline::Draft {
        receipt_id: 9_007_199_254_740_993,
        version: "AAAAAAAAAAE=".into(),
        submission,
        lines: vec![ReceiptServerLine {
            product_id: 42,
            receipt_line_id: 9_007_199_254_740_994,
        }],
    }));
    receipt
}

#[test]
fn numeric_keyboard_and_product_lookup_follow_the_same_line_after_reorder() {
    let mut receipt = ReceiptDraft::default();
    let target = receipt.lines[0].id;
    let second = receipt.add_line().unwrap();
    let mut harness = harness(receipt, None);
    harness.state().port.grant(true, true, true);
    harness.run();

    harness
        .get_by_role_and_label(Role::TextInput, "Số lượng, dòng 1")
        .focus();
    harness.run();
    text(&mut harness, "2.5000");
    harness.key_press(Key::Tab);
    harness.run();
    assert!(harness.get_by_label("Đơn giá nhập, dòng 1").is_focused());
    text(&mut harness, "3.0000");
    assert!(harness.state().port.empty());

    click(&mut harness, "Chọn sản phẩm, dòng 1");
    let Request::References(References::Product, _, reply) = harness.state().port.take() else {
        panic!("expected product lookup from the selected line");
    };
    harness.get_by_label("Đưa dòng 1 xuống").focus();
    harness.run();
    harness.key_press(Key::Enter);
    harness.run();
    assert_eq!(harness.state().receipt.lines[0].id, second);
    assert_eq!(harness.state().receipt.lines[1].id, target);
    assert!(
        reply
            .send(Ok(vec![reference(17, "Cà phê · SP-17")]))
            .is_ok()
    );
    harness.run();
    click(&mut harness, "Chọn Cà phê · SP-17 · ID 17");
    let rows = &harness.state().receipt.lines;
    assert_eq!(rows[1].product.as_ref().map(|value| value.id), Some(17));
    assert_eq!(rows[1].quantity, "2.5000");
    assert_eq!(rows[1].unit_cost, "3.0000");
    assert!(rows[0].product.is_none());
    assert!(harness.state().port.empty());
}

#[test]
fn posting_requires_confirmation_and_repeated_clicks_send_one_action() {
    let receipt = synced_receipt();
    let local = stored(&receipt, 5);
    let mut harness = harness(receipt, Some(local.clone()));
    harness.state().port.grant(true, true, true);
    harness.run();
    harness
        .get_by_role_and_label(Role::TextInput, "Số lượng, dòng 1")
        .focus();
    harness.run();
    harness.key_press(Key::Enter);
    harness.run();
    assert!(harness.query_by_label("Xác nhận ghi sổ").is_none());
    assert!(harness.state().port.empty());
    click(&mut harness, "Ghi sổ phiếu nhập");
    assert!(harness.state().port.empty());
    click(&mut harness, "Hủy ghi sổ");
    assert!(harness.state().port.empty());
    click(&mut harness, "Ghi sổ phiếu nhập");
    harness.get_by_label("Xác nhận ghi sổ").click();
    harness.get_by_label("Xác nhận ghi sổ").click();
    harness.run();
    let Request::Write(snapshot, ReceiptAction::Post, reply) = harness.state().port.take() else {
        panic!("expected one explicit Post");
    };
    assert_eq!(*snapshot, local);
    click(&mut harness, "Ghi sổ phiếu nhập");
    assert!(harness.state().port.empty());

    let mut posted = harness.state().receipt.clone();
    posted.set_server_baseline(Some(ReceiptServerBaseline::Posted {
        receipt_id: 9_007_199_254_740_993,
        posted_at_utc: "2026-04-05T06:07:08Z".into(),
    }));
    let persisted = stored(&posted, 6);
    harness.state_mut().receipt = posted;
    harness.state_mut().stored = Some(persisted.clone());
    assert!(reply.send(ReceiptResult::Saved(persisted)).is_ok());
    harness.run();
    assert!(harness.query_by_label("Đã ghi sổ phiếu nhập.").is_some());
    click(&mut harness, "Ghi sổ phiếu nhập");
    assert!(harness.state().port.empty());
}

#[test]
fn a_changed_local_buffer_cannot_use_an_older_saved_revision() {
    let receipt = valid_receipt();
    let local = stored(&receipt, 1);
    let mut harness = harness(receipt, Some(local.clone()));
    harness.state().port.grant(true, true, true);
    harness.run();
    harness
        .get_by_role_and_label(Role::TextInput, "Số lượng, dòng 1")
        .focus();
    harness.run();
    text(&mut harness, "6");
    assert_ne!(harness.state().receipt.lines[0].quantity, "2.0000");
    click(&mut harness, "Lưu lên máy chủ");
    assert!(harness.state().port.empty());
    assert!(
        harness
            .query_by_label("Lưu bản nháp cục bộ trước khi gửi.")
            .is_some()
    );

    harness.state_mut().receipt = valid_receipt();
    harness.run();
    click(&mut harness, "Lưu lên máy chủ");
    let Request::Write(snapshot, ReceiptAction::SaveServer, _) = harness.state().port.take() else {
        panic!("expected manually saved revision");
    };
    assert_eq!(*snapshot, local);
}

#[test]
fn a_reference_reply_from_the_previous_auth_generation_is_discarded() {
    let mut harness = harness(ReceiptDraft::default(), None);
    harness.state().port.grant(true, true, true);
    harness.run();
    click(&mut harness, "Chọn sản phẩm, dòng 1");
    let Request::References(References::Product, _, reply) = harness.state().port.take() else {
        panic!("expected one product lookup");
    };
    harness.state_mut().view.as_mut().unwrap().auth_generation += 1;
    harness.run();
    assert!(reply.send(Ok(vec![reference(17, "Kết quả cũ")])).is_err());
    harness.state().port.grant(true, true, true);
    harness.run();
    assert!(harness.state().receipt.lines[0].product.is_none());
    assert!(harness.query_by_label("Chọn Kết quả cũ · ID 17").is_none());
}
