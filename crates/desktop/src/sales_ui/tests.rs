use std::{cell::RefCell, collections::VecDeque};

use api_client::dto::{SalesDetail, SalesList, decode_success};
use client_core::{
    drafts::{Draft, Scope},
    recovery::{OperationKind, PendingWrite, RecoveryProtocol},
    sales::{SalesLineBinding, SalesServerLine, SalesSettlement},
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
            panic!("expected Sales capabilities");
        };
        assert!(
            reply
                .send(Ok(SalesCapabilities { read, write, post }))
                .is_ok()
        );
    }

    fn empty(&self) -> bool {
        self.0.borrow().is_empty()
    }
}

struct State {
    ui: SalesUi,
    sale: SalesDraft,
    stored: Option<StoredDraft>,
    view: Option<ProductViewKey>,
    fence_clear: bool,
    port: FakePort,
}

fn key(actor: i32) -> ProductViewKey {
    let mut workspace = Workspace::default();
    workspace.update(Message::Session(Some(scope(actor))));
    let (tab, _) = workspace.new_sales_document();
    ProductViewKey {
        workspace: workspace.context().unwrap(),
        tab,
        auth_generation: 1,
    }
}

fn scope(actor: i32) -> Scope {
    Scope::from_verified_context(
        "https://example.test",
        "11111111-2222-4333-8444-555555555555",
        actor,
    )
    .unwrap()
}

fn harness(sale: SalesDraft, stored: Option<StoredDraft>) -> Harness<'static, State> {
    Harness::builder()
        .with_size((1130.0, 740.0))
        .with_context_setup(crate::app::configure_fonts)
        .build_ui_state(
            |ui, state| {
                let services = state.view.clone().map(|view| SalesServices {
                    view,
                    fence_clear: state.fence_clear,
                    catalog: None,
                    port: &state.port,
                });
                state.ui.show(
                    ui,
                    Id::unique("sales-under-test"),
                    false,
                    SalesEditorInput {
                        sale: &mut state.sale,
                        stored: state.stored.as_ref(),
                        services: services.as_ref(),
                    },
                );
            },
            State {
                ui: SalesUi::default(),
                sale,
                stored,
                view: Some(key(11)),
                fence_clear: true,
                port: FakePort::default(),
            },
        )
}

fn click(harness: &mut Harness<'_, State>, label: &str) {
    harness.get_by_label(label).click();
    harness.run();
}

fn text(harness: &mut Harness<'_, State>, label: &str, value: &str) {
    harness
        .get_by_role_and_label(Role::TextInput, label)
        .focus();
    harness.run();
    harness.event(Event::Text(value.into()));
    harness.run();
}

fn stored(model: &SalesDraft, revision: u64) -> StoredDraft {
    let mut draft = Draft::sales();
    draft.body = DraftBody::Sales(Box::new(model.clone()));
    StoredDraft { draft, revision }
}

fn reference(id: i32, label: &str) -> SalesReference {
    SalesReference {
        id,
        label: label.into(),
    }
}

fn valid_sale() -> SalesDraft {
    let mut sale = SalesDraft::default();
    sale.sale_date = "2024-04-20".into();
    sale.customer = Some(reference(7, "Khách hàng A"));
    sale.warehouse = Some(reference(8, "Kho A"));
    sale.employee = Some(reference(9, "Nguyễn Thị C"));
    sale.lines[0].product = Some(reference(42, "Cà phê"));
    sale.lines[0].qty = "2.0000".into();
    sale.lines[0].unit_price = "3.2500".into();
    sale
}

fn synced_sale() -> SalesDraft {
    let mut sale = valid_sale();
    let mut submission = sale.validate_submission().unwrap();
    let line_id = sale.lines[0].id;
    let server_id = 9_007_199_254_740_994;
    submission.lines[0].sale_line_id = server_id;
    let prepared = PendingWrite::journaled(
        scope(11),
        RecoveryProtocol::Web5,
        OperationKind::SalesCreate,
        None,
        "0123456789abcdef".repeat(4),
        None,
    )
    .unwrap();
    sale.set_settlement(
        Some(SalesServerBaseline::Draft {
            sale_id: 9_007_199_254_740_993,
            sale_number: "SA0000000042".into(),
            version: "AAAAAAAAAAE=".into(),
            total_amount: "6.5000".into(),
            submission,
            lines: vec![SalesServerLine {
                sale_line_id: server_id,
                product_id: 42,
                unit: "gói".into(),
                line_amount: "6.5000".into(),
                posted_unit_cost: None,
                cost_amount: None,
            }],
        }),
        SalesSettlement {
            operation_id: prepared.record().operation_id(),
            committed: true,
        },
        Some(vec![SalesLineBinding {
            line_id,
            sale_line_id: server_id,
        }]),
    );
    assert!(sale.is_synced());
    sale
}

#[test]
fn duplicate_product_lines_and_explicit_gift_use_sales_submission_fields() {
    let mut sale = valid_sale();
    sale.add_line().unwrap();
    sale.lines[1].product = Some(reference(42, "Cà phê"));
    let mut harness = harness(sale, None);
    harness.state().port.grant(true, true, true);
    harness.run();
    text(&mut harness, "Số lượng, dòng 2", "1.5000");
    harness.key_press(Key::Tab);
    harness.run();
    assert!(harness.get_by_label("Đơn giá bán, dòng 2").is_focused());
    harness.event(Event::Text("9.1250".into()));
    harness.run();
    click(&mut harness, "Hàng tặng, dòng 2");
    assert!(harness.state().sale.lines[1].is_gift);
    assert!(harness.state().port.empty());

    click(&mut harness, "Lưu lên máy chủ");
    assert!(harness.state().port.empty());
    harness.state_mut().stored = Some(stored(&harness.state().sale, 1));
    harness.run();
    click(&mut harness, "Lưu lên máy chủ");
    let Request::Write(snapshot, SalesAction::SaveServer, _) = harness.state().port.take() else {
        panic!("expected explicit server save");
    };
    let DraftBody::Sales(sale) = snapshot.draft.body else {
        panic!("expected Sales draft");
    };
    let sent = sale.validate_submission().unwrap();
    assert_eq!(sent.lines.len(), 2);
    assert_eq!(sent.lines[0].product_id, sent.lines[1].product_id);
    assert_eq!(sent.lines[1].sale_line_id, 0);
    assert_eq!(sent.lines[1].unit_price, "9.1250");
    assert!(sent.lines[1].is_gift);
    assert!(harness.state().port.empty());
}

#[test]
fn sales_post_is_explicit_single_and_old_actor_cannot_adopt_an_ack() {
    let sale = synced_sale();
    let local = stored(&sale, 3);
    let mut harness = harness(sale, Some(local.clone()));
    harness.state().port.grant(true, true, true);
    harness.run();
    click(&mut harness, "Ghi sổ phiếu bán");
    assert!(harness.state().port.empty());
    click(&mut harness, "Hủy ghi sổ");
    assert!(harness.state().port.empty());
    click(&mut harness, "Ghi sổ phiếu bán");
    click(&mut harness, "Xác nhận ghi sổ");
    let Request::Write(snapshot, SalesAction::Post, reply) = harness.state().port.take() else {
        panic!("expected one Sales Post");
    };
    assert_eq!(*snapshot, local);
    click(&mut harness, "Ghi sổ phiếu bán");
    assert!(harness.state().port.empty());

    harness.state_mut().view = None;
    harness.run();
    harness.state_mut().view = Some(key(12));
    harness.state_mut().sale = SalesDraft::default();
    harness.state_mut().stored = None;
    harness.state_mut().fence_clear = false;
    harness.run();
    let mut old_settled = synced_sale();
    old_settled.set_settlement(
        Some(SalesServerBaseline::Posted {
            sale_id: 9_007_199_254_740_993,
            version: "AAAAAAAAAAI=".into(),
            posted_at_utc: "2026-03-12T10:30:00Z".into(),
            detail: None,
        }),
        old_settled.last_settled().unwrap(),
        None,
    );
    assert!(
        reply
            .send(SalesResult::Saved(stored(&old_settled, 4)))
            .is_err()
    );
    harness.state().port.grant(true, true, true);
    harness.run();
    assert!(harness.query_by_label("Đã ghi sổ phiếu bán.").is_none());
    assert!(harness.state().sale.baseline().is_none());
    click(&mut harness, "Ghi sổ phiếu bán");
    assert!(harness.state().port.empty());
}

#[test]
fn sales_history_passes_opaque_cursors_and_shows_server_cost_without_rounding() {
    let mut harness = harness(SalesDraft::default(), None);
    harness.state().port.grant(true, false, false);
    harness.run();
    click(&mut harness, "Các phiếu bán gần đây");
    let Request::History(None, first) = harness.state().port.take() else {
        panic!("expected initial history");
    };
    let mut page: SalesList = decode_success(include_str!(
        "../../../../contracts/fixtures/web2-v1/sales-list-response.json"
    ))
    .unwrap();
    let cursor = "opaque+=/v1:page-2".to_owned().try_into().unwrap();
    page.next_cursor = Some(cursor);
    assert!(first.send(Ok(page)).is_ok());
    harness.run();
    click(&mut harness, "Trang sau");
    let Request::History(Some(cursor), second) = harness.state().port.take() else {
        panic!("expected opaque next cursor");
    };
    assert_eq!(cursor.as_str(), "opaque+=/v1:page-2");
    assert!(
        second
            .send(Ok(decode_success(include_str!(
                "../../../../contracts/fixtures/web2-v1/sales-list-response.json"
            ))
            .unwrap()))
            .is_ok()
    );
    harness.run();
    click(&mut harness, "Mở SA0000000042 · 2024-02-29 · Đã ghi sổ");
    let Request::Detail(id, detail) = harness.state().port.take() else {
        panic!("expected detail read");
    };
    assert_eq!(id, i64::MAX);
    let posted: SalesDetail = decode_success(include_str!(
        "../../../../contracts/fixtures/web2-v1/sales-get-posted-response.json"
    ))
    .unwrap();
    assert!(detail.send(Ok(posted)).is_ok());
    harness.run();
    assert!(
        harness
            .query_by_label("Tổng tiền máy chủ · 2.5001")
            .is_some()
    );
    assert!(
        harness
            .query_by_label("Lãi gộp máy chủ · -0.7500")
            .is_some()
    );
    assert!(
        harness
            .query_all_by_label("Đơn giá vốn đã ghi · 1.00000001")
            .count()
            > 0
    );
    assert!(harness.state().port.empty());
}

#[test]
fn a_write_timeout_keeps_the_own_editor_and_reconnect_does_not_send_again() {
    let sale = valid_sale();
    let local = stored(&sale, 2);
    let mut harness = harness(sale, Some(local.clone()));
    harness.state().port.grant(true, true, true);
    harness.run();
    click(&mut harness, "Lưu lên máy chủ");
    let Request::Write(_, SalesAction::SaveServer, reply) = harness.state().port.take() else {
        panic!("expected explicit Sales save");
    };
    let prepared = PendingWrite::journaled(
        scope(11),
        RecoveryProtocol::Web5,
        OperationKind::SalesCreate,
        None,
        "0123456789abcdef".repeat(4),
        Some(local.draft.id),
    )
    .unwrap();
    harness.state_mut().fence_clear = false;
    assert!(
        reply
            .send(SalesResult::Uncertain {
                record: Box::new(prepared.record().clone()),
                error: None,
            })
            .is_ok()
    );
    harness.run();
    assert!(
        harness
            .query_by_label("UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi.")
            .is_some()
    );
    assert_eq!(harness.state().sale.lines[0].qty, "2.0000");

    let mut same_owner = harness.state().view.clone().unwrap();
    same_owner.auth_generation += 1;
    harness.state_mut().view = None;
    harness.run();
    harness.state_mut().view = Some(same_owner);
    harness.run();
    harness.state().port.grant(true, true, true);
    harness.run();
    click(&mut harness, "Lưu lên máy chủ");
    assert!(harness.state().port.empty());

    harness.state_mut().view = Some(key(12));
    harness.state_mut().sale = SalesDraft::default();
    harness.state_mut().stored = None;
    harness.run();
    harness.state().port.grant(true, true, true);
    harness.run();
    assert!(
        harness
            .query_by_label("UNKNOWN · Chưa xác định kết quả ghi. Xem mục đối soát thao tác ghi.")
            .is_none()
    );
    assert!(
        harness
            .query_by_label("Thao tác ghi đang bị khóa. Xem mục đối soát.")
            .is_some()
    );
    click(&mut harness, "Lưu lên máy chủ");
    assert!(harness.state().port.empty());
}

#[test]
fn external_line_review_requires_matching_read_and_explicit_clean_snapshot_confirmation() {
    use client_core::sales::{SalesSubmission, SalesSubmissionLine};

    let current: SalesDetail = decode_success(include_str!(
        "../../../../contracts/fixtures/web2-v1/sales-get-draft-response.json"
    ))
    .unwrap();
    let mut sale = synced_sale();
    let mut terminal = sale.last_settled().unwrap();
    terminal.committed = false;
    let inputs = current
        .lines
        .iter()
        .map(|line| SalesSubmissionLine {
            sale_line_id: line.sale_line_id.get(),
            product_id: line.product_id.get(),
            qty: line.qty.as_str().to_owned(),
            unit_price: line.unit_price.as_str().to_owned(),
            is_gift: line.is_gift,
        })
        .collect();
    let lines = current
        .lines
        .iter()
        .map(|line| SalesServerLine {
            sale_line_id: line.sale_line_id.get(),
            product_id: line.product_id.get(),
            unit: line.unit.clone(),
            line_amount: line.line_amount.as_str().to_owned(),
            posted_unit_cost: None,
            cost_amount: None,
        })
        .collect();
    sale.set_settlement(
        Some(SalesServerBaseline::Draft {
            sale_id: current.sale_id.get(),
            sale_number: current.sale_number.clone(),
            version: current.version.as_str().to_owned(),
            total_amount: current.total_amount.as_str().to_owned(),
            submission: SalesSubmission {
                sale_date: current.sale_date.as_str().to_owned(),
                customer_id: current.customer_id.get(),
                warehouse_id: current.warehouse_id.get(),
                employee_id: current.employee_id.get(),
                note: current.note.clone(),
                lines: inputs,
            },
            lines,
        }),
        terminal,
        None,
    );
    assert!(sale.requires_review());
    let clean = stored(&sale, 5);
    let initial_date = sale.sale_date.clone();
    let mut harness = harness(sale, Some(clean.clone()));
    harness.state().port.grant(true, true, true);
    harness.run();
    const ADOPT: &str = "Dùng bản nháp máy chủ đã đối chiếu";
    assert!(harness.query_by_label(ADOPT).is_none());
    click(&mut harness, "Đối chiếu với máy chủ");
    let Request::Detail(id, reply) = harness.state().port.take() else {
        panic!("expected current Sales detail");
    };
    assert_eq!(id, i64::MAX);
    assert!(reply.send(Ok(current)).is_ok());
    harness.run();
    assert!(harness.query_by_label(ADOPT).is_some());

    harness.state_mut().sale.sale_date = "2024-04-22".into();
    harness.run();
    assert!(harness.query_by_label(ADOPT).is_none());
    harness.state_mut().sale.sale_date = initial_date;
    harness.run();
    harness.get_by_label(ADOPT).focus();
    harness.run();
    harness.key_press(Key::Enter);
    harness.run();
    assert!(harness.state().port.empty());
    click(&mut harness, "Giữ bản nháp cục bộ");
    assert!(harness.state().port.empty());

    harness.get_by_label(ADOPT).focus();
    harness.run();
    harness.key_press(Key::Enter);
    harness.run();
    click(&mut harness, "Xác nhận thay bản nháp");
    let Request::Adopt(snapshot, reply) = harness.state().port.take() else {
        panic!("expected local adoption only");
    };
    assert_eq!(*snapshot, clean);
    assert!(reply.send(false).is_ok());
    harness.run();
    assert!(
        harness
            .query_by_label("Không thể dùng bản nháp đã đối chiếu. Nội dung hiện tại vẫn còn.")
            .is_some()
    );
    assert!(harness.state().sale.requires_review());
    assert!(harness.state().port.empty());
}

#[test]
fn sales_preview_uses_the_print_model_pages_and_forbidden_spool_requires_a_fresh_read() {
    use crate::{
        print_ui::PrintRequest,
        printing::{PrintDocument, PrintKind},
        printing_runtime::{PrintFailure, PrinterChoice},
    };

    let mut harness = harness(SalesDraft::default(), None);
    harness.state().port.grant(true, false, false);
    harness.run();
    click(&mut harness, "Các phiếu bán gần đây");
    let Request::History(None, list) = harness.state().port.take() else {
        panic!("expected Sales history");
    };
    assert!(
        list.send(Ok(decode_success(include_str!(
            "../../../../contracts/fixtures/web2-v1/sales-list-response.json"
        ))
        .unwrap()))
            .is_ok()
    );
    harness.run();
    assert!(harness.query_by_label("Xem trước khi in").is_none());
    click(&mut harness, "Mở SA0000000042 · 2024-02-29 · Đã ghi sổ");
    let Request::Detail(id, reply) = harness.state().port.take() else {
        panic!("expected exact read");
    };
    assert_eq!(id, i64::MAX);

    let mut source: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fixtures/web2-v1/sales-get-posted-response.json"
    ))
    .unwrap();
    let template = source["data"]["lines"][0].clone();
    let rows: Vec<_> = (1..=65)
        .map(|index| {
            let mut row = template.clone();
            row["saleLineId"] = serde_json::json!((9_007_199_254_740_992_i64 + index).to_string());
            row["lineNo"] = serde_json::json!(index);
            row
        })
        .collect();
    source["data"]["lines"] = serde_json::json!(rows);
    source["data"]["totalAmount"] = serde_json::json!("162.5000");
    source["data"]["totalCost"] = serde_json::json!("81.2500");
    source["data"]["grossProfit"] = serde_json::json!("81.2500");
    let detail: SalesDetail = decode_success(&source.to_string()).unwrap();
    let printed = PrintDocument::sales(&detail);
    assert!(printed.pages.len() >= 2);
    assert!(reply.send(Ok(detail)).is_ok());
    harness.run();
    click(&mut harness, "Xem trước khi in");
    assert!(
        harness
            .query_by_label(&printed.pages[0].page_mark())
            .is_some()
    );
    click(&mut harness, "Trang in sau");
    assert!(
        harness
            .query_by_label(&printed.pages[1].page_mark())
            .is_some()
    );
    click(&mut harness, "Trang in trước");
    assert!(
        harness
            .query_by_label(&printed.pages[0].page_mark())
            .is_some()
    );

    let Request::Print(PrintRequest::Printers(reply)) = harness.state().port.take() else {
        panic!("expected discovery");
    };
    assert!(
        reply
            .send(Ok(vec![PrinterChoice {
                name: "Máy in thử nghiệm".into(),
                available: true
            }]))
            .is_ok()
    );
    harness.run();
    click(&mut harness, "Chọn máy in");
    click(&mut harness, "Máy in thử nghiệm");
    click(&mut harness, "In chứng từ");
    click(&mut harness, "Xác nhận gửi đến máy in");
    let Request::Print(PrintRequest::Spool(document, _, reply)) = harness.state().port.take()
    else {
        panic!("expected print job");
    };
    assert_eq!(document.identity.kind, PrintKind::Sales);
    assert_eq!(*document, printed);
    assert!(reply.send(Err(PrintFailure::Forbidden)).is_ok());
    harness.run();
    assert!(
        harness
            .query_by_label("Máy chủ từ chối quyền xem chứng từ để in.")
            .is_some()
    );
    assert!(harness.query_by_label("Xem trước khi in").is_none());
    assert!(harness.state().port.empty());
}
